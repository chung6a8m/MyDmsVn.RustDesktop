use std::{cell::RefCell, collections::VecDeque};

use client_core::{
    drafts::Scope,
    workspace::{Message, Workspace},
};
use egui::{Event, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};

use super::*;

#[derive(Default)]
struct FakePort {
    requests: RefCell<VecDeque<Request>>,
    full: bool,
}

impl ProductPort for FakePort {
    fn submit(&self, request: Request) -> bool {
        if self.full {
            return false;
        }
        self.requests.borrow_mut().push_back(request);
        true
    }
}

impl FakePort {
    fn grant(&self, read: bool, write: bool) {
        let Some(Request::Permissions(reply)) = self.requests.borrow_mut().pop_front() else {
            panic!("expected current permission request");
        };
        reply.send(Ok(ProductPermissions { read, write })).unwrap();
    }

    fn query(&self) -> (Query, oneshot::Sender<Result<ReadResult, RequestFailure>>) {
        let Some(Request::Read(query, reply)) = self.requests.borrow_mut().pop_front() else {
            panic!("expected search");
        };
        (query, reply)
    }

    fn write(&self) -> (ProductMutation, oneshot::Sender<WriteResult>) {
        let Some(Request::Write(mutation, reply)) = self.requests.borrow_mut().pop_front() else {
            panic!("expected write");
        };
        (mutation, reply)
    }

    fn empty(&self) -> bool {
        self.requests.borrow().is_empty()
    }
}

struct State {
    feature: ProductUi,
    key: Option<ProductViewKey>,
    original_key: ProductViewKey,
    allow_write: bool,
    port: FakePort,
}

impl State {
    fn with_page_size(page_size: i32) -> Self {
        let mut workspace = Workspace::default();
        let scope = Scope::from_verified_context(
            "https://server.test",
            "11111111-2222-4333-8444-555555555555",
            41,
        )
        .unwrap();
        workspace.update(Message::Session(Some(scope)));
        let original_key = ProductViewKey {
            workspace: workspace.context().unwrap(),
            tab: workspace.open_tab(None).unwrap(),
            auth_generation: 1,
        };
        let feature = ProductUi {
            query: ProductPageQuery {
                page_size,
                ..ProductPageQuery::default()
            },
            ..ProductUi::default()
        };
        Self {
            feature,
            key: Some(original_key.clone()),
            original_key,
            allow_write: true,
            port: FakePort::default(),
        }
    }

    fn reauth(&mut self, generation: u64) {
        let mut key = self.original_key.clone();
        key.auth_generation = generation;
        self.key = Some(key);
    }
}

fn harness(page_size: i32) -> Harness<'static, State> {
    Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(crate::app::configure_fonts)
        .build_ui_state(
            |ui, state| {
                let services = state.key.clone().map(|view| ProductServices {
                    view,
                    fence_clear: state.allow_write,
                    port: &state.port,
                });
                ui.push_id("product-test", |ui| {
                    state.feature.show(
                        ui,
                        Id::unique("product-under-test"),
                        false,
                        services.as_ref(),
                    );
                });
            },
            State::with_page_size(page_size),
        )
}

fn click(harness: &mut Harness<'_, State>, label: &str) {
    harness.get_by_label(label).click();
    harness.run();
}

fn text(harness: &mut Harness<'_, State>, field: &str, value: &str) {
    harness
        .get_by_role_and_label(Role::TextInput, field)
        .focus();
    harness.run();
    harness.event(Event::Text(value.into()));
    harness.run();
}

fn field(harness: &Harness<'_, State>, label: &str) -> String {
    harness
        .get_by_role_and_label(Role::TextInput, label)
        .value()
        .unwrap()
}

fn product(id: i32, code: &str, name: &str) -> Product {
    Product {
        id: id.try_into().unwrap(),
        code: code.into(),
        name: name.into(),
        unit: "Cái".into(),
        is_active: true,
    }
}

fn page(
    reply: oneshot::Sender<Result<ReadResult, RequestFailure>>,
    products: Vec<Product>,
    number: i32,
    size: i32,
    total: i64,
) {
    assert!(
        reply
            .send(Ok(ReadResult::Page(ProductPage {
                items: products,
                page_number: number,
                page_size: size,
                total_count: total,
            })))
            .is_ok()
    );
}

fn show_empty_page(harness: &mut Harness<'_, State>) {
    let (Query::Page(query), reply) = harness.state().port.query() else {
        panic!("expected product list");
    };
    page(reply, vec![], query.page_number, query.page_size, 0);
    harness.run();
}

fn begin_create(harness: &mut Harness<'_, State>) {
    click(harness, "Tạo sản phẩm");
    text(harness, "Mã sản phẩm", "RD03-A");
    text(harness, "Tên sản phẩm", "Cà phê");
    text(harness, "Đơn vị", "Gói");
}

#[test]
fn reversed_queries_keep_the_new_result_and_use_authenticated_generation() {
    let mut harness = harness(50);
    harness.state().port.grant(true, false);
    harness.run();
    let (Query::Page(initial), older) = harness.state().port.query() else {
        panic!("expected management page");
    };
    assert!(initial.search.is_empty());

    text(&mut harness, "Tìm sản phẩm", "cà phê");
    click(&mut harness, "Tìm kiếm");
    let (Query::Page(filtered), newer) = harness.state().port.query() else {
        panic!("expected new query");
    };
    assert_eq!(filtered.search, "cà phê");
    page(newer, vec![product(2, "NEW", "Kết quả mới")], 1, 50, 1);
    harness.run();
    assert!(harness.query_by_label("Chọn sản phẩm NEW").is_some());
    page(older, vec![product(1, "OLD", "Kết quả cũ")], 1, 50, 1);
    harness.run();
    assert!(harness.query_by_label("Chọn sản phẩm NEW").is_some());
    assert!(harness.query_by_label("Chọn sản phẩm OLD").is_none());

    click(&mut harness, "Tìm kiếm");
    let (_, prior_generation) = harness.state().port.query();
    harness.state_mut().reauth(2);
    harness.run();
    assert!(
        prior_generation
            .send(Ok(ReadResult::Lookup(vec![])))
            .is_err()
    );
    assert!(harness.query_by_label("Chọn sản phẩm NEW").is_none());
    harness.state().port.grant(false, false);
    harness.run();
    assert!(
        harness
            .query_by_label("Tài khoản hiện tại không có quyền xem sản phẩm.")
            .is_some()
    );
    assert!(harness.query_by_label("Chọn sản phẩm NEW").is_none());
    assert!(harness.state().port.empty());
}

#[test]
fn paging_rolls_back_the_requested_page_when_busy_and_lookup_uses_its_own_request() {
    let mut harness = harness(1);
    harness.state().port.grant(true, true);
    harness.run();
    let (Query::Page(initial), reply) = harness.state().port.query() else {
        panic!("expected management query");
    };
    assert_eq!(initial.page_number, 1);
    page(reply, vec![product(1, "FIRST", "Hàng một")], 1, 1, 2);
    harness.run();

    harness.state_mut().port.full = true;
    click(&mut harness, "Trang sau");
    assert!(harness.query_by_label(BUSY).is_some());
    assert_eq!(harness.state().feature.query.page_number, 1);
    assert!(harness.query_by_label("Chọn sản phẩm FIRST").is_some());
    assert!(harness.state().port.empty());

    harness.state_mut().port.full = false;
    click(&mut harness, "Trang sau");
    let (Query::Page(next), reply) = harness.state().port.query() else {
        panic!("expected page two");
    };
    assert_eq!(next.page_number, 2);
    page(reply, vec![product(2, "SECOND", "Hàng hai")], 2, 1, 2);
    harness.run();
    assert!(harness.query_by_label("Chọn sản phẩm SECOND").is_some());

    click(&mut harness, "Tra cứu nhanh");
    let (Query::Lookup(search), reply) = harness.state().port.query() else {
        panic!("expected quick lookup");
    };
    assert_eq!(search, "");
    assert!(
        reply
            .send(Ok(ReadResult::Lookup(vec![ProductLookup {
                id: 2.try_into().unwrap(),
                code: "L2".into(),
                name: "Tra cứu hai".into(),
                is_active: true,
            }])))
            .is_ok()
    );
    harness.run();
    assert!(harness.query_all_by_value("Tra cứu hai").count() > 0);
    assert!(harness.query_by_label("Chọn sản phẩm SECOND").is_none());
}

#[test]
fn save_is_explicit_and_once_while_offline_and_uncertain_forms_keep_their_input() {
    let mut harness = harness(50);
    harness.state().port.grant(true, true);
    harness.run();
    show_empty_page(&mut harness);
    begin_create(&mut harness);

    harness.key_press(Key::Enter);
    harness.run();
    assert!(harness.state().port.empty());
    harness.state_mut().key = None;
    harness.run();
    click(&mut harness, "Lưu sản phẩm");
    assert!(harness.state().port.empty());
    assert_eq!(field(&harness, "Tên sản phẩm"), "Cà phê");

    harness.state_mut().reauth(2);
    harness.run();
    harness.state().port.grant(true, true);
    harness.run();
    show_empty_page(&mut harness);
    click(&mut harness, "Lưu sản phẩm");
    let (ProductMutation::Create(body), reply) = harness.state().port.write() else {
        panic!("expected explicit create");
    };
    assert_eq!(
        (body.code.as_str(), body.name.as_str(), body.unit.as_str()),
        ("RD03-A", "Cà phê", "Gói")
    );
    click(&mut harness, "Lưu sản phẩm");
    assert!(harness.state().port.empty());
    harness.state_mut().allow_write = false;
    assert!(reply.send(WriteResult::Unknown(None)).is_ok());
    harness.run();
    assert!(
        harness
            .query_by_label("UNKNOWN · Chưa xác định kết quả ghi. Xem mục đối soát thao tác ghi.")
            .is_some()
    );
    assert_eq!(field(&harness, "Tên sản phẩm"), "Cà phê");
    click(&mut harness, "Lưu sản phẩm");
    assert!(harness.state().port.empty());
    assert!(!harness.state_mut().feature.request_close());
    harness.run();
    assert!(
        harness
            .query_by_label("Lưu hoặc hủy thay đổi sản phẩm trước khi đóng tab.")
            .is_some()
    );
    click(&mut harness, "Hủy sửa sản phẩm");
    assert!(harness.state_mut().feature.request_close());
}

#[test]
fn stale_success_during_reauth_blocks_a_second_save_from_the_same_form() {
    let mut harness = harness(50);
    harness.state().port.grant(true, true);
    harness.run();
    show_empty_page(&mut harness);
    begin_create(&mut harness);
    click(&mut harness, "Lưu sản phẩm");
    let (_, reply) = harness.state().port.write();
    harness.state_mut().reauth(2);
    harness.run();
    assert!(
        reply
            .send(WriteResult::Saved(product(33, "RD03-A", "Host normalized")))
            .is_ok()
    );
    harness.state().port.grant(true, true);
    harness.run();
    show_empty_page(&mut harness);
    assert_eq!(field(&harness, "Tên sản phẩm"), "Cà phê");
    assert!(
        harness
            .query_by_label(
                "Hủy sửa và chọn lại sản phẩm để đối chiếu dữ liệu hiện hành trước khi ghi tiếp."
            )
            .is_some()
    );
    click(&mut harness, "Lưu sản phẩm");
    assert!(harness.state().port.empty());
}

#[test]
fn readonly_revocation_hides_clean_data_and_a_new_editor_cannot_undo_into_the_previous_product() {
    let mut harness = harness(50);
    harness.state().port.grant(true, true);
    harness.run();
    let (_, reply) = harness.state().port.query();
    page(
        reply,
        vec![product(1, "A", "Sản phẩm A"), product(2, "B", "Sản phẩm B")],
        1,
        50,
        2,
    );
    harness.run();

    click(&mut harness, "Chọn sản phẩm A");
    text(&mut harness, "Tên sản phẩm", " riêng");
    assert!(field(&harness, "Tên sản phẩm").contains("riêng"));
    click(&mut harness, "Hủy sửa sản phẩm");
    click(&mut harness, "Chọn sản phẩm B");
    harness
        .get_by_role_and_label(Role::TextInput, "Tên sản phẩm")
        .focus();
    harness.run();
    harness.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(field(&harness, "Tên sản phẩm"), "Sản phẩm B");

    harness.state_mut().reauth(2);
    harness.run();
    assert!(
        harness
            .query_by_role_and_label(Role::TextInput, "Tên sản phẩm")
            .is_none()
    );
    assert!(harness.query_by_label("Chọn sản phẩm A").is_none());
    harness.state().port.grant(true, false);
    harness.run();
    let (_, reply) = harness.state().port.query();
    page(reply, vec![product(1, "A", "Sản phẩm A")], 1, 50, 1);
    harness.run();
    click(&mut harness, "Tạo sản phẩm");
    assert!(
        harness
            .query_by_role_and_label(Role::TextInput, "Mã sản phẩm")
            .is_none()
    );
    click(&mut harness, "Chọn sản phẩm A");
    assert_eq!(field(&harness, "Tên sản phẩm"), "Sản phẩm A");
    assert!(harness.state().port.empty());
}

#[test]
fn changing_active_sends_only_that_action_and_reloads_the_page_after_acknowledgement() {
    let mut harness = harness(50);
    harness.state().port.grant(true, true);
    harness.run();
    let (_, reply) = harness.state().port.query();
    page(reply, vec![product(19, "ACTIVE", "Trà")], 1, 50, 1);
    harness.run();
    click(&mut harness, "Chọn sản phẩm ACTIVE");
    click(&mut harness, "Ngừng hoạt động");
    let (ProductMutation::SetActive { id, is_active }, reply) = harness.state().port.write() else {
        panic!("expected independent state mutation");
    };
    assert_eq!(id, 19);
    assert!(!is_active);
    assert!(harness.state().port.empty());
    assert!(reply.send(WriteResult::ActiveChanged(19, false)).is_ok());
    harness.run();
    let (Query::Page(_), refreshed) = harness.state().port.query() else {
        panic!("expected an authorized page refresh");
    };
    page(refreshed, vec![], 1, 50, 0);
    harness.run();
    assert!(harness.query_by_label("Kích hoạt sản phẩm").is_some());
    assert!(
        harness
            .query_by_label("Đã cập nhật trạng thái sản phẩm.")
            .is_some()
    );
    assert!(harness.state().port.empty());
}
