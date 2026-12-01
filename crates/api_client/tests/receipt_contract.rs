use api_client::{
    dto::decode_object,
    receipt::{
        FrozenReceiptMutation, ReceiptCreateRequest, ReceiptMutation, ReceiptPostRequest,
        ReceiptUpdateRequest,
    },
};
use client_core::{
    drafts::Scope,
    recovery::{OperationKind, RecoveryProtocol},
};

const EPOCH: &str = "11111111-2222-4333-8444-555555555555";
const ID: i64 = 9007199254740993;

fn scope() -> Scope {
    Scope::from_verified_context("https://receipt.invalid", EPOCH, 42).unwrap()
}

#[test]
fn receipt_write_fixtures_prepare_the_three_distinct_registered_intents() {
    let create: ReceiptCreateRequest = decode_object(include_str!(
        "../../../contracts/fixtures/web4-v1/receipt-create-request.json"
    ))
    .unwrap();
    let update: ReceiptUpdateRequest = decode_object(include_str!(
        "../../../contracts/fixtures/web4-v1/receipt-update-request.json"
    ))
    .unwrap();
    let post: ReceiptPostRequest = decode_object(include_str!(
        "../../../contracts/fixtures/web4-v1/receipt-post-request.json"
    ))
    .unwrap();
    for (mutation, kind, target) in [
        (
            ReceiptMutation::Create(create),
            OperationKind::ReceiptCreate,
            None,
        ),
        (
            ReceiptMutation::Update {
                id: ID,
                body: update,
            },
            OperationKind::ReceiptUpdate,
            Some(ID),
        ),
        (
            ReceiptMutation::Post { id: ID, body: post },
            OperationKind::ReceiptPost,
            Some(ID),
        ),
    ] {
        let (_, prepared) =
            FrozenReceiptMutation::new(scope(), RecoveryProtocol::Web5, None, mutation).unwrap();
        assert_eq!(prepared.record().journal_kind(), Some(kind));
        assert_eq!(prepared.record().target_id(), target);
        assert_eq!(prepared.record().method(), kind.method());
        assert_eq!(prepared.record().route_scope(), kind.route_scope());
    }
}

#[test]
fn a_receipt_save_cannot_freeze_duplicate_product_lines() {
    let original = include_str!("../../../contracts/fixtures/web4-v1/receipt-create-request.json");
    let mut mutated: serde_json::Value = serde_json::from_str(original).unwrap();
    mutated["lines"][1]["productId"] = mutated["lines"][0]["productId"].clone();
    let create: ReceiptCreateRequest = decode_object(&mutated.to_string()).unwrap();
    assert!(
        FrozenReceiptMutation::new(
            scope(),
            RecoveryProtocol::Web5,
            None,
            ReceiptMutation::Create(create),
        )
        .is_err()
    );
}
