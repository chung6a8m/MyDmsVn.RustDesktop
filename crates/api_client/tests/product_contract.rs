use api_client::{
    dto::{ProductSaveRequest, decode_list, decode_success},
    products::{FrozenProductMutation, ProductLookup, ProductMutation, ProductPage},
};
use client_core::{
    drafts::Scope,
    recovery::{Catalog, ReadbackKind},
};

#[test]
fn pinned_product_lookup_and_paged_list_have_distinct_success_types() {
    const LOOKUP: &str =
        include_str!("../../../contracts/fixtures/web2-v1/catalog-products-response.json");
    const TRANSCRIPT: &str =
        include_str!("../../../contracts/fixtures/native/net48-catalog-security-transcript.json");
    let lookup = decode_list::<ProductLookup>(LOOKUP).unwrap();
    assert_eq!(lookup[0].id.get(), 104);
    let transcript: serde_json::Value = serde_json::from_str(TRANSCRIPT).unwrap();
    let response = transcript
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["caseId"] == "VPS02-PRODUCT-LIST" && row["variant"] == "success")
        .unwrap();
    let page: ProductPage = decode_success(&response["body"].to_string()).unwrap();
    assert_eq!(
        (page.page_number, page.page_size, page.total_count),
        (2, 25, 1)
    );
    assert_eq!(page.items[0].unit, "kg");
    assert!(decode_success::<ProductPage>(LOOKUP).is_err());
}

#[test]
fn typed_product_mutations_prepare_distinct_nonjournalled_intents() {
    let scope = Scope::from_verified_context(
        "https://fixture.invalid",
        "11111111-2222-4333-8444-555555555555",
        42,
    )
    .unwrap();
    let form = || ProductSaveRequest {
        code: "P1".into(),
        name: "Hàng hóa".into(),
        unit: "kg".into(),
    };
    let (_, create) =
        FrozenProductMutation::new(scope.clone(), ProductMutation::Create(form())).unwrap();
    let (_, update) = FrozenProductMutation::new(
        scope.clone(),
        ProductMutation::Update {
            id: 104,
            body: form(),
        },
    )
    .unwrap();
    let (_, active) = FrozenProductMutation::new(
        scope.clone(),
        ProductMutation::SetActive {
            id: 104,
            is_active: false,
        },
    )
    .unwrap();
    assert_eq!(create.record().readback_code(), Some("P1"));
    assert_eq!(update.record().target_id(), Some(104));
    assert_ne!(
        update.record().operation_id(),
        active.record().operation_id()
    );
    assert_eq!(
        update.record().readback_kind(),
        Some(ReadbackKind::CatalogUpdate(Catalog::Products))
    );
    assert_eq!(
        active.record().readback_kind(),
        Some(ReadbackKind::CatalogSetActive(Catalog::Products))
    );
    assert!(
        FrozenProductMutation::new(
            scope,
            ProductMutation::SetActive {
                id: 0,
                is_active: false
            }
        )
        .is_err()
    );
}
