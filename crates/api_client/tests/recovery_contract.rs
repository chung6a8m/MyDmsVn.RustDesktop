use api_client::web4::FrozenMutation;
use client_core::{
    drafts::Scope,
    recovery::{OperationKind, RecoveryProtocol},
};

#[test]
fn exact_original_mutation_retains_original_bytes_and_canonical_fingerprint() {
    let scope = Scope::from_verified_context(
        "https://fixture.invalid",
        "11111111-2222-4333-8444-555555555555",
        42,
    )
    .unwrap();
    let body = include_str!("../../../contracts/fixtures/web4-v1/receipt-post-request.json");
    let (mutation, prepared) = FrozenMutation::new(
        scope,
        RecoveryProtocol::Web5,
        OperationKind::ReceiptPost,
        Some(9007199254740993),
        None,
        body,
    )
    .unwrap();
    assert_eq!(mutation.record(), prepared.record());
    assert_eq!(mutation.body(), body.as_bytes());
    assert_eq!(
        mutation.route(),
        "/api/v1/goods-receipts/9007199254740993/post"
    );
    assert_eq!(
        mutation.record().fingerprint(),
        "519d7bcfa0f068db0a89cc031f00eed1b7327835fe4dd9ab4ddd4afe4341803f"
    );
}
