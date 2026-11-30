use std::{cell::RefCell, collections::VecDeque};

use api_client::catalog::{Customer, CustomerMutation, Warehouse, WarehouseMutation};
use client_core::{
    drafts::Scope,
    workspace::{Message, Workspace},
};
use egui::{Event, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};

use super::{io::Port, *};

#[derive(Default)]
struct Fake {
    requests: RefCell<VecDeque<Request>>,
    full: bool,
}

impl Port for Fake {
    fn submit(&self, request: Request) -> bool {
        if self.full {
            return false;
        }
        self.requests.borrow_mut().push_back(request);
        true
    }
}

impl Fake {
    fn grant(&self, kind: ReferenceCatalog, read: bool, write: bool) {
        let Some(Request::Permissions(pending, response)) = self.requests.borrow_mut().pop_front()
        else {
            panic!("expected permission check");
        };
        assert_eq!(pending, kind);
        response
            .send(Ok(CatalogPermissions { read, write }))
            .unwrap();
    }

    fn read(
        &self,
        kind: ReferenceCatalog,
    ) -> (Query, oneshot::Sender<Result<Page, RequestFailure>>) {
        let Some(Request::Read(pending, query, response)) = self.requests.borrow_mut().pop_front()
        else {
            panic!("expected current catalog read");
        };
        assert_eq!(pending, kind);
        (query, response)
    }

    fn write(&self) -> (Mutation, oneshot::Sender<Written>) {
        let Some(Request::Write(mutation, response)) = self.requests.borrow_mut().pop_front()
        else {
            panic!("expected explicit mutation");
        };
        (mutation, response)
    }

    fn empty(&self) -> bool {
        self.requests.borrow().is_empty()
    }
}

struct State {
    ui: CatalogUi,
    auth: Option<ProductViewKey>,
    first_auth: ProductViewKey,
    port: Fake,
    writable: bool,
    pickup_only: bool,
    choices: Vec<ReferenceKey>,
}

impl State {
    fn new(kind: ReferenceCatalog, pickup_only: bool, page_size: i32) -> Self {
        let mut scope_fixture = Workspace::default();
        let scope = Scope::from_verified_context(
            "https://example.test",
            "11111111-2222-4333-8444-555555555555",
            42,
        )
        .unwrap();
        scope_fixture.update(Message::Session(Some(scope)));
        let first_auth = ProductViewKey {
            workspace: scope_fixture.context().unwrap(),
            tab: scope_fixture.open_tab(None).unwrap(),
            auth_generation: 1,
        };
        let mut ui = CatalogUi::new(kind);
        ui.picker.query.page_size = page_size;
        Self {
            ui,
            auth: Some(first_auth.clone()),
            first_auth,
            port: Fake::default(),
            writable: true,
            pickup_only,
            choices: Vec::new(),
        }
    }

    fn reauth(&mut self, generation: u64) {
        self.auth = Some(ProductViewKey {
            auth_generation: generation,
            ..self.first_auth.clone()
        });
    }
}

fn harness(kind: ReferenceCatalog, picker: bool, page_size: i32) -> Harness<'static, State> {
    harness_for(State::new(kind, picker, page_size))
}

fn harness_for(state: State) -> Harness<'static, State> {
    Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(crate::app::configure_fonts)
        .build_ui_state(
            |ui, state| {
                let services = state.auth.clone().map(|view| CatalogServices {
                    view,
                    fence_clear: state.writable,
                    port: &state.port,
                });
                let id = Id::unique("catalog-test");
                if state.pickup_only {
                    if let Some(key) = state.ui.picker.show(ui, id, services.as_ref()) {
                        state.choices.push(key);
                    }
                } else {
                    state.ui.show(ui, id, false, services.as_ref());
                }
            },
            state,
        )
}

fn click(harness: &mut Harness<'_, State>, label: &str) {
    harness.get_by_label(label).click();
    harness.run();
}

fn text(harness: &mut Harness<'_, State>, field: &str, text: &str) {
    harness
        .get_by_role_and_label(Role::TextInput, field)
        .focus();
    harness.run();
    harness.event(Event::Text(text.into()));
    harness.run();
}

fn value(harness: &Harness<'_, State>, field: &str) -> String {
    harness
        .get_by_role_and_label(Role::TextInput, field)
        .value()
        .unwrap()
}

fn reply(
    sender: oneshot::Sender<Result<Page, RequestFailure>>,
    rows: Vec<Row>,
    number: i32,
    size: i32,
    total: i64,
) {
    assert!(
        sender
            .send(Ok(Page {
                rows,
                number,
                size,
                total
            }))
            .is_ok()
    );
}

fn warehouse(id: i32, code: &str, name: &str) -> Row {
    Warehouse {
        id: id.try_into().unwrap(),
        code: code.into(),
        name: name.into(),
        address: None,
        is_active: true,
    }
    .into()
}

fn customer(id: i32, code: &str, name: &str) -> Row {
    Customer {
        id: id.try_into().unwrap(),
        code: code.into(),
        name: name.into(),
        address: None,
        phone: None,
        tax_code: None,
        is_active: true,
    }
    .into()
}

#[test]
fn reusable_picker_confirms_typed_ids_despite_repeated_names_and_paging() {
    let kind = ReferenceCatalog::Warehouse;
    let mut harness = harness(kind, true, 1);
    harness.state().port.grant(kind, true, false);
    harness.run();
    let (Query::Page(query), first) = harness.state().port.read(kind) else {
        panic!("expected numbered active-only query");
    };
    assert!(!query.include_inactive);
    reply(first, vec![warehouse(7, "K-A", "Tên trùng")], 1, 1, 2);
    harness.run();
    click(&mut harness, "Chọn Tên trùng · K-A · ID 7");
    assert!(harness.state().choices.is_empty());
    click(&mut harness, "Xác nhận lựa chọn");
    assert_eq!(
        harness.state().choices,
        vec![ReferenceKey::new(kind, 7).unwrap()]
    );

    harness.state_mut().port.full = true;
    click(&mut harness, "Trang sau");
    assert_eq!(harness.state().ui.picker.query.page_number, 1);
    assert!(harness.query_by_label(BUSY).is_some());
    harness.state_mut().port.full = false;
    click(&mut harness, "Trang sau");
    let (Query::Page(query), second) = harness.state().port.read(kind) else {
        panic!("expected second page");
    };
    assert_eq!(query.page_number, 2);
    reply(second, vec![warehouse(8, "K-B", "Tên trùng")], 2, 1, 2);
    harness.run();
    assert!(
        harness
            .query_by_label("Đã chọn Tên trùng · K-A · ID 7")
            .is_some()
    );
    assert_eq!(harness.state().choices.len(), 1);
    click(&mut harness, "Chọn Tên trùng · K-B · ID 8");
    click(&mut harness, "Xác nhận lựa chọn");
    assert_eq!(
        harness.state().choices,
        vec![
            ReferenceKey::new(kind, 7).unwrap(),
            ReferenceKey::new(kind, 8).unwrap()
        ]
    );
}

#[test]
fn customer_picker_keeps_the_latest_query_and_returns_a_customer_at_the_same_numeric_id() {
    let kind = ReferenceCatalog::Customer;
    let mut harness = harness(kind, true, 50);
    harness.state().port.grant(kind, true, false);
    harness.run();
    let (_, older) = harness.state().port.read(kind);
    text(&mut harness, "Tìm trong danh mục", "KH");
    click(&mut harness, "Tìm kiếm");
    let (_, newest) = harness.state().port.read(kind);
    reply(newest, vec![customer(7, "KH", "Tên trùng")], 1, 50, 1);
    harness.run();
    reply(older, vec![customer(8, "OLD", "Tên cũ")], 1, 50, 1);
    harness.run();
    assert!(harness.query_by_label("Chọn Tên cũ · OLD · ID 8").is_none());
    click(&mut harness, "Chọn Tên trùng · KH · ID 7");
    click(&mut harness, "Xác nhận lựa chọn");
    let selected = harness.state().choices[0];
    assert_eq!(selected, ReferenceKey::new(kind, 7).unwrap());
    assert_ne!(
        selected,
        ReferenceKey::new(ReferenceCatalog::Warehouse, 7).unwrap()
    );

    click(&mut harness, "Tra cứu nhanh");
    let (Query::Quick(text), quick) = harness.state().port.read(kind) else {
        panic!("expected look-up");
    };
    assert_eq!(text, "KH");
    reply(quick, vec![], 1, 50, 0);
    harness.run();
    assert!(
        harness
            .query_by_label("Không tìm thấy mục phù hợp.")
            .is_some()
    );
    assert!(
        harness
            .query_by_label("Đã chọn Tên trùng · KH · ID 7")
            .is_some()
    );
    click(&mut harness, "Xác nhận lựa chọn");
    assert_eq!(harness.state().choices.len(), 1);
}

#[test]
fn customer_form_sends_typed_fields_once_and_keeps_unsaved_text_when_the_ack_is_missing() {
    let kind = ReferenceCatalog::Customer;
    let mut harness = harness(kind, false, 50);
    harness.state().port.grant(kind, true, true);
    harness.run();
    let (_, initial) = harness.state().port.read(kind);
    reply(initial, vec![], 1, 50, 0);
    harness.run();
    click(&mut harness, "Tạo khách hàng");
    text(&mut harness, "Mã khách hàng", "KH-4");
    text(&mut harness, "Tên khách hàng", "Công ty B");
    text(&mut harness, "Địa chỉ", "Hà Nội");
    text(&mut harness, "Điện thoại", "024");
    text(&mut harness, "Mã số thuế", "0199");
    harness.key_press(Key::Enter);
    harness.run();
    assert!(harness.state().port.empty());
    assert!(!harness.state_mut().ui.request_close());

    harness.state_mut().auth = None;
    harness.run();
    click(&mut harness, "Lưu thay đổi");
    assert!(harness.state().port.empty());
    assert_eq!(value(&harness, "Điện thoại"), "024");
    harness.state_mut().reauth(2);
    harness.run();
    harness.state().port.grant(kind, true, true);
    harness.run();
    let (_, next) = harness.state().port.read(kind);
    reply(next, vec![], 1, 50, 0);
    harness.run();

    click(&mut harness, "Lưu thay đổi");
    let (Mutation::Customer(CustomerMutation::Create(body)), ack) = harness.state().port.write()
    else {
        panic!("expected Customer create");
    };
    assert_eq!(
        (
            &body.code[..],
            &body.name[..],
            body.address.as_deref(),
            body.phone.as_deref(),
            body.tax_code.as_deref()
        ),
        (
            "KH-4",
            "Công ty B",
            Some("Hà Nội"),
            Some("024"),
            Some("0199")
        )
    );
    click(&mut harness, "Lưu thay đổi");
    assert!(harness.state().port.empty());
    harness.state_mut().writable = false;
    assert!(ack.send(Written::Unknown(None)).is_ok());
    harness.run();
    assert!(
        harness
            .query_by_label("UNKNOWN · Chưa xác định kết quả ghi. Xem mục đối soát thao tác ghi.")
            .is_some()
    );
    assert_eq!(value(&harness, "Tên khách hàng"), "Công ty B");
    assert_eq!(value(&harness, "Mã số thuế"), "0199");
    click(&mut harness, "Lưu thay đổi");
    assert!(harness.state().port.empty());
}

#[test]
fn warehouse_form_has_its_own_payload_and_stale_ack_cannot_enable_a_duplicate() {
    let kind = ReferenceCatalog::Warehouse;
    let mut harness = harness(kind, false, 50);
    harness.state().port.grant(kind, true, true);
    harness.run();
    let (_, initial) = harness.state().port.read(kind);
    reply(initial, vec![], 1, 50, 0);
    harness.run();
    click(&mut harness, "Tạo kho");
    assert!(
        harness
            .query_by_role_and_label(Role::TextInput, "Điện thoại")
            .is_none()
    );
    text(&mut harness, "Mã kho", "WH-OLD");
    text(&mut harness, "Tên kho", "Kho cũ");
    click(&mut harness, "Lưu thay đổi");
    let (Mutation::Warehouse(WarehouseMutation::Create(body)), ack) = harness.state().port.write()
    else {
        panic!("expected Warehouse create");
    };
    assert_eq!(
        (&body.code[..], &body.name[..], body.address),
        ("WH-OLD", "Kho cũ", None)
    );
    harness.state_mut().reauth(2);
    harness.run();
    harness.state().port.grant(kind, true, true);
    assert!(
        ack.send(Written::Saved(warehouse(5, "WH-NEW", "Kho đổi tên")))
            .is_ok()
    );
    harness.run();
    let (_, refreshed) = harness.state().port.read(kind);
    reply(refreshed, vec![], 1, 50, 0);
    harness.run();

    assert_eq!(value(&harness, "Mã kho"), "WH-OLD");
    assert_eq!(value(&harness, "Tên kho"), "Kho cũ");
    assert!(
        harness
            .query_by_label(
                "Hủy sửa và chọn lại mục để đối chiếu dữ liệu hiện hành trước khi ghi tiếp."
            )
            .is_some()
    );
    click(&mut harness, "Lưu thay đổi");
    assert!(harness.state().port.empty());
}

#[test]
fn revocation_hides_clean_warehouse_and_undo_never_crosses_editors() {
    let kind = ReferenceCatalog::Warehouse;
    let mut harness = harness(kind, false, 50);
    harness.state().port.grant(kind, true, true);
    harness.run();
    let (_, initial) = harness.state().port.read(kind);
    reply(
        initial,
        vec![warehouse(1, "W-A", "Kho A"), warehouse(2, "W-B", "Kho B")],
        1,
        50,
        2,
    );
    harness.run();
    click(&mut harness, "Chọn Kho A · W-A · ID 1");
    text(&mut harness, "Tên kho", " riêng");
    assert!(value(&harness, "Tên kho").contains("riêng"));
    click(&mut harness, "Hủy sửa");
    click(&mut harness, "Chọn Kho B · W-B · ID 2");
    harness
        .get_by_role_and_label(Role::TextInput, "Tên kho")
        .focus();
    harness.run();
    harness.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(value(&harness, "Tên kho"), "Kho B");

    harness.state_mut().reauth(2);
    harness.run();
    harness.state().port.grant(kind, false, false);
    harness.run();
    assert!(
        harness
            .query_by_label("Tài khoản hiện tại không có quyền xem danh mục.")
            .is_some()
    );
    assert!(
        harness
            .query_by_role_and_label(Role::TextInput, "Tên kho")
            .is_none()
    );
    assert!(harness.query_by_label("Chọn Kho B · W-B · ID 2").is_none());
    click(&mut harness, "Tạo kho");
    assert!(harness.state().port.empty());
}

#[test]
fn standalone_quick_picker_reads_without_a_desktop_permission_request() {
    let kind = ReferenceCatalog::Warehouse;
    let mut state = State::new(kind, true, 50);
    state.ui.picker = CatalogPicker::new(kind);
    let mut harness = harness_for(state);
    let (Query::Quick(search), lookup) = harness.state().port.read(kind) else {
        panic!("expected bearer-protected quick lookup");
    };
    assert!(search.is_empty());
    reply(
        lookup,
        vec![warehouse(7, "K-QUICK", "Kho tra cứu")],
        1,
        50,
        1,
    );
    harness.run();
    click(&mut harness, "Chọn Kho tra cứu · K-QUICK · ID 7");
    click(&mut harness, "Xác nhận lựa chọn");
    assert_eq!(
        harness.state().choices,
        vec![ReferenceKey::new(kind, 7).unwrap()]
    );
    assert!(harness.state().port.empty());
}
