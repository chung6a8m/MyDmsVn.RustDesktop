use client_core::{
    drafts::Scope,
    products::{
        ProductField, ProductForm, ProductInputError, ProductPageQuery, ProductQueries,
        ProductViewKey,
    },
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

#[test]
fn only_latest_lookup_for_the_current_tab_and_authenticated_generation_can_apply() {
    let mut workspace = Workspace::default();
    workspace.update(Message::Session(Some(owner(1))));
    let tab = workspace.open_tab(None).unwrap();
    let current = ProductViewKey {
        workspace: workspace.context().unwrap(),
        tab,
        auth_generation: 3,
    };
    let mut queries = ProductQueries::default();
    let first = queries.begin(current.clone());
    let second = queries.begin(current.clone());
    assert!(queries.accepts(&second, &current));
    assert!(!queries.accepts(&first, &current));

    let new_tab = ProductViewKey {
        tab: workspace.open_tab(None).unwrap(),
        ..current.clone()
    };
    assert!(!queries.accepts(&second, &new_tab));
    let new_session = ProductViewKey {
        auth_generation: 4,
        ..current.clone()
    };
    assert!(!queries.accepts(&second, &new_session));
    workspace.update(Message::Session(Some(owner(2))));
    let new_owner = ProductViewKey {
        workspace: workspace.context().unwrap(),
        ..current.clone()
    };
    assert!(!queries.accepts(&second, &new_owner));

    queries.invalidate();
    assert!(!queries.accepts(&second, &current));
}

#[test]
fn product_validation_uses_host_display_whitespace_and_utf16_length() {
    let valid = ProductForm {
        code: "HÀNG-01".into(),
        name: "Cà phê".into(),
        unit: "kg".into(),
    };
    assert!(valid.errors().is_empty());
    let invalid = ProductForm {
        code: " \u{a0}\t".into(),
        name: "a\0b".into(),
        unit: "🙃".repeat(17),
    };
    assert_eq!(
        invalid.errors(),
        vec![
            (ProductField::Code, ProductInputError::Required),
            (ProductField::Name, ProductInputError::InvalidCharacter),
            (ProductField::Unit, ProductInputError::MaximumLength),
        ],
    );
    let page = ProductPageQuery::default();
    assert!(page.is_valid());
    assert!(
        !ProductPageQuery {
            search: "x\0".into(),
            ..page.clone()
        }
        .is_valid()
    );
    assert!(
        !ProductPageQuery {
            page_number: 0,
            ..page
        }
        .is_valid()
    );
}
