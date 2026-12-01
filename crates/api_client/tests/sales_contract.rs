use api_client::{
    dto::{SalesLineId, decode_object},
    sales::{
        FrozenSalesMutation, SalesCreateRequest, SalesMutation, SalesPostRequest,
        SalesUpdateRequest,
    },
};
use client_core::{
    drafts::Scope,
    recovery::{OperationKind, RecoveryProtocol},
};

const SALE_ID: i64 = i64::MAX;
const CREATE: &str = include_str!("../../../contracts/fixtures/web4-v1/sales-create-request.json");
const UPDATE: &str = include_str!("../../../contracts/fixtures/web4-v1/sales-update-request.json");
const POST: &str = include_str!("../../../contracts/fixtures/web4-v1/sales-post-request.json");

fn scope() -> Scope {
    Scope::from_verified_context(
        "https://sales.invalid",
        "11111111-2222-4333-8444-555555555555",
        42,
    )
    .unwrap()
}

#[test]
fn sales_fixtures_keep_duplicate_products_gift_price_and_distinct_intents() {
    let create: SalesCreateRequest = decode_object(CREATE).unwrap();
    assert!(
        create
            .lines
            .iter()
            .all(|line| line.sale_line_id.as_str() == "0")
    );
    assert_eq!(create.lines[0].product_id, create.lines[2].product_id);
    assert!(create.lines[2].is_gift);
    assert_eq!(create.lines[2].unit_price.as_str(), "3.0000");

    for (kind, target, mutation) in [
        (
            OperationKind::SalesCreate,
            None,
            SalesMutation::Create(create),
        ),
        (
            OperationKind::SalesUpdate,
            Some(SALE_ID),
            SalesMutation::Update {
                id: SALE_ID,
                body: decode_object::<SalesUpdateRequest>(UPDATE).unwrap(),
            },
        ),
        (
            OperationKind::SalesPost,
            Some(SALE_ID),
            SalesMutation::Post {
                id: SALE_ID,
                body: decode_object::<SalesPostRequest>(POST).unwrap(),
            },
        ),
    ] {
        let (_, prepared) =
            FrozenSalesMutation::new(scope(), RecoveryProtocol::Web5, None, mutation).unwrap();
        assert_eq!(prepared.record().journal_kind(), Some(kind));
        assert_eq!(prepared.record().target_id(), target);
        assert_eq!(prepared.record().route_scope(), kind.route_scope());
    }
}

#[test]
fn update_rejects_repeated_persisted_identity_but_allows_multiple_new_lines() {
    let mut update: SalesUpdateRequest = decode_object(UPDATE).unwrap();
    update.lines[1].sale_line_id = update.lines[0].sale_line_id.clone();
    let freeze = |body| {
        FrozenSalesMutation::new(
            scope(),
            RecoveryProtocol::Web4,
            None,
            SalesMutation::Update { id: SALE_ID, body },
        )
    };
    assert!(freeze(update).is_err());

    let mut update: SalesUpdateRequest = decode_object(UPDATE).unwrap();
    update.lines[1].sale_line_id = SalesLineId::try_from("0".to_owned()).unwrap();
    update.lines[2].sale_line_id = SalesLineId::try_from("0".to_owned()).unwrap();
    assert!(freeze(update).is_ok());
}

#[test]
fn sales_freezes_200_new_lines_and_rejects_line_201() {
    let expansion: serde_json::Value = serde_json::from_str(include_str!(
        "../../../contracts/fixtures/web2-v1/sales-200-lines-expansion.json"
    ))
    .unwrap();
    let line = serde_json::json!({
        "saleLineId": "0",
        "productId": expansion["productId"],
        "qty": expansion["qty"],
        "unitPrice": expansion["unitPrice"],
        "isGift": expansion["isGift"],
    });
    let count = expansion["count"].as_u64().unwrap() as usize;
    let mut body: serde_json::Value = serde_json::from_str(CREATE).unwrap();
    body["lines"] = serde_json::json!(vec![line; count]);
    let create: SalesCreateRequest = decode_object(&body.to_string()).unwrap();
    let freeze = |create| {
        FrozenSalesMutation::new(
            scope(),
            RecoveryProtocol::Web4,
            None,
            SalesMutation::Create(create),
        )
    };
    assert!(freeze(create).is_ok());

    let mut create: SalesCreateRequest = decode_object(&body.to_string()).unwrap();
    create
        .lines
        .push(decode_object(&body["lines"][0].to_string()).unwrap());
    assert!(freeze(create).is_err());
}
