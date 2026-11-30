use api_client::{
    catalog::{
        CatalogLookup, Customer, CustomerMutation, CustomerSaveRequest, FrozenCustomerMutation,
        FrozenWarehouseMutation, Warehouse, WarehouseMutation, WarehousePage, WarehouseSaveRequest,
    },
    dto::{decode_list, decode_success},
};
use client_core::{
    drafts::Scope,
    recovery::{Catalog, ReadbackKind},
};

fn response(case: &str) -> String {
    let transcript: serde_json::Value = serde_json::from_str(include_str!(
        "../../../contracts/fixtures/native/net48-catalog-security-transcript.json"
    ))
    .unwrap();
    transcript
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["caseId"] == case && row["variant"] == "success")
        .unwrap()["body"]
        .to_string()
}

fn scope() -> Scope {
    Scope::from_verified_context(
        "https://fixture.invalid",
        "11111111-2222-4333-8444-555555555555",
        42,
    )
    .unwrap()
}

#[test]
fn warehouse_and_customer_keep_their_pinned_shapes_and_shared_lookup_wire_format() {
    let page: WarehousePage = decode_success(&response("VPS02-WAREHOUSE-LIST")).unwrap();
    assert_eq!(
        (page.page_number, page.page_size, page.total_count),
        (2, 25, 1)
    );
    assert_eq!(page.items[0].address, None);
    let customer: Customer = decode_success(&response("VPS02-CUSTOMER-GET")).unwrap();
    assert_eq!(customer.id.get(), 1);
    assert_eq!(
        (customer.address, customer.phone, customer.tax_code),
        (None, None, None)
    );
    assert!(
        decode_success::<Warehouse>(
            r#"{"data":{"id":1,"code":"W1","name":"Kho","phone":"1","isActive":true}}"#
        )
        .is_err()
    );
    assert!(
        decode_success::<Customer>(
            r#"{"data":{"id":"1","code":"C1","name":"Khách hàng","isActive":true}}"#
        )
        .is_err()
    );

    let warehouses: Vec<CatalogLookup> = decode_list(include_str!(
        "../../../contracts/fixtures/web2-v1/catalog-warehouses-response.json"
    ))
    .unwrap();
    let customers: Vec<CatalogLookup> = decode_list(include_str!(
        "../../../contracts/fixtures/web2-v1/catalog-customers-response.json"
    ))
    .unwrap();
    assert_eq!(warehouses[0].id.get(), 102);
    assert_eq!(customers[0].id.get(), 101);
}

#[test]
fn frozen_mutations_keep_equal_numeric_targets_in_distinct_catalogs() {
    let (_, warehouse) = FrozenWarehouseMutation::new(
        scope(),
        WarehouseMutation::Update {
            id: 7,
            body: WarehouseSaveRequest {
                code: "W7".into(),
                name: "Kho".into(),
                address: None,
            },
        },
    )
    .unwrap();
    let (_, customer) = FrozenCustomerMutation::new(
        scope(),
        CustomerMutation::Update {
            id: 7,
            body: CustomerSaveRequest {
                code: "C7".into(),
                name: "Khách".into(),
                address: None,
                phone: None,
                tax_code: None,
            },
        },
    )
    .unwrap();
    assert_eq!(
        warehouse.record().target_id(),
        customer.record().target_id()
    );
    assert_eq!(
        warehouse.record().readback_kind(),
        Some(ReadbackKind::CatalogUpdate(Catalog::Warehouses))
    );
    assert_eq!(
        customer.record().readback_kind(),
        Some(ReadbackKind::CatalogUpdate(Catalog::Customers))
    );
    assert_ne!(
        warehouse.record().route_scope(),
        customer.record().route_scope()
    );
}

#[test]
fn catalog_saves_enforce_the_pinned_required_text_and_utf16_bounds() {
    let mut body = CustomerSaveRequest {
        code: "  C7  ".into(),
        name: "Khách".into(),
        address: Some("x".repeat(500)),
        phone: Some("x".repeat(64)),
        tax_code: Some("x".repeat(32)),
    };
    let (_, accepted) =
        FrozenCustomerMutation::new(scope(), CustomerMutation::Create(body.clone())).unwrap();
    assert_eq!(accepted.record().readback_code(), Some("  C7  "));
    body.phone = Some("🙂".repeat(33));
    assert!(FrozenCustomerMutation::new(scope(), CustomerMutation::Create(body)).is_err());
    assert!(
        FrozenWarehouseMutation::new(
            scope(),
            WarehouseMutation::Update {
                id: 7,
                body: WarehouseSaveRequest {
                    code: "W7".into(),
                    name: " \t\u{a0}".into(),
                    address: None,
                },
            },
        )
        .is_err()
    );
}
