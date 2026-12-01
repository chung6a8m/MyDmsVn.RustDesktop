use client_core::{
    catalog::{
        CatalogField, CatalogInputError, ReferenceCatalog, ReferenceKey, ReferenceOption,
        ReferencePicker,
    },
    customers::CustomerForm,
    drafts::Scope,
    products::ProductViewKey,
    warehouses::WarehouseForm,
    workspace::{Message, Workspace},
};

fn owner(actor: i32) -> Scope {
    Scope::from_verified_context(
        "https://contract.invalid",
        "11111111-2222-4333-8444-555555555555",
        actor,
    )
    .unwrap()
}

fn option(catalog: ReferenceCatalog, id: i32) -> ReferenceOption {
    ReferenceOption {
        key: ReferenceKey::new(catalog, id).unwrap(),
        code: format!("REF-{id}"),
        name: "Trùng tên".into(),
    }
}

#[test]
fn selection_is_typed_and_survives_reordered_or_empty_pages_but_not_owner_switch() {
    let mut workspace = Workspace::default();
    workspace.update(Message::Session(Some(owner(1))));
    let tab = workspace.open_tab(None).unwrap();
    let view = ProductViewKey {
        workspace: workspace.context().unwrap(),
        tab,
        auth_generation: 1,
    };
    let mut picker = ReferencePicker::new(ReferenceCatalog::Warehouse);
    let old = picker.begin(view.clone());
    let current = picker.begin(view.clone());
    assert!(picker.apply(
        &current,
        &view,
        vec![
            option(ReferenceCatalog::Warehouse, 2),
            option(ReferenceCatalog::Warehouse, 1),
        ]
    ));
    let selected = picker.confirm(1).unwrap();
    assert_eq!(selected.id(), 1);
    assert_eq!(selected.catalog(), ReferenceCatalog::Warehouse);
    assert_ne!(selected, option(ReferenceCatalog::Customer, 1).key);
    assert!(!picker.apply(&old, &view, vec![option(ReferenceCatalog::Warehouse, 2)]));

    let empty = picker.begin(view.clone());
    assert!(picker.apply(&empty, &view, vec![]));
    assert!(picker.options().is_empty());
    assert!(picker.confirm(2).is_none());
    assert_eq!(picker.selected(), Some(selected));

    workspace.update(Message::Session(Some(owner(2))));
    let new_view = ProductViewKey {
        workspace: workspace.context().unwrap(),
        ..view.clone()
    };
    let new = picker.begin(new_view.clone());
    assert!(!picker.apply(&new, &new_view, vec![option(ReferenceCatalog::Customer, 1)]));
    assert!(picker.selected().is_none());
    assert!(!picker.apply(&empty, &view, vec![option(ReferenceCatalog::Warehouse, 1)]));
}

#[test]
fn warehouse_and_customer_validate_only_their_pinned_fields() {
    let warehouse = WarehouseForm {
        code: " W-01 ".into(),
        name: "Kho".into(),
        address: None,
    };
    assert!(warehouse.errors().is_empty());
    let customer = CustomerForm {
        code: "C-01".into(),
        name: "Khách".into(),
        address: Some("🙃".repeat(251)),
        phone: Some("x".repeat(65)),
        tax_code: Some("x".repeat(33)),
    };
    assert_eq!(
        customer.errors(),
        vec![
            (CatalogField::Address, CatalogInputError::MaximumLength),
            (CatalogField::Phone, CatalogInputError::MaximumLength),
            (CatalogField::TaxCode, CatalogInputError::MaximumLength),
        ]
    );
    let invalid = WarehouseForm {
        code: " \u{a0}\t".into(),
        name: "Kho\0".into(),
        address: Some("A".repeat(500)),
    };
    assert_eq!(
        invalid.errors(),
        vec![
            (CatalogField::Code, CatalogInputError::Required),
            (CatalogField::Name, CatalogInputError::InvalidCharacter),
        ]
    );
}
