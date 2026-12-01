use client_core::{
    drafts::DraftId,
    recovery::{OperationKind, RecoveryProtocol},
};

use super::*;
use crate::{
    dto::{InputDecimal, ReceiptVersion},
    receipt::{self, DocumentStatus, FrozenReceiptMutation, ReceiptMutation, ReceiptMutationAck},
};

const RECEIPT_ID: i64 = 9007199254740993;
const CREATE_BODY: &str =
    include_str!("../../../contracts/fixtures/web4-v1/receipt-create-request.json");
const CREATE_ACK: &str =
    include_str!("../../../contracts/fixtures/web4-v1/receipt-create-response.json");
const UPDATE_BODY: &str =
    include_str!("../../../contracts/fixtures/web4-v1/receipt-update-request.json");
const UPDATE_ACK: &str =
    include_str!("../../../contracts/fixtures/web4-v1/receipt-update-response.json");
const POST_ACK: &str =
    include_str!("../../../contracts/fixtures/web4-v1/receipt-post-response.json");

#[tokio::test]
async fn receipt_reads_bind_detail_filters_capabilities_and_active_employee_identity() {
    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let generation = session.generation;
    let scope = session.scope.unwrap();
    let posted: Value = serde_json::from_str(include_str!(
        "../../../contracts/fixtures/web3-v1/receipt-get-posted-response.json"
    ))
    .unwrap();

    let read = client.clone();
    let owner = scope.clone();
    let capabilities = spawn(async move { receipt::capabilities(&read, generation, &owner).await });
    let request = server
        .next("GET /api/v1/auth/capabilities?feature=goods-receipts")
        .await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":{"read":true,"write":true,"post":false}}),
    );
    assert!(!capabilities.await.unwrap().unwrap().post);

    let read = client.clone();
    let owner = scope.clone();
    let detail = spawn(async move { receipt::get(&read, generation, &owner, RECEIPT_ID).await });
    let request = server
        .next("GET /api/v1/goods-receipts/9007199254740993")
        .await;
    request.bearer("mockBearerOne");
    request.respond("200 OK", "", &posted);
    let detail = detail.await.unwrap().unwrap();
    assert_eq!(detail.receipt_id.get(), RECEIPT_ID);
    assert_eq!(
        detail.posted_at_utc.unwrap().as_str(),
        "2026-11-01T02:03:04.1234567Z"
    );
    assert!(!detail.warehouse_is_active);

    let read = client.clone();
    let owner = scope.clone();
    let page = spawn(async move {
        receipt::list(
            &read,
            generation,
            &owner,
            receipt::ReceiptListQuery {
                page_number: 2,
                page_size: 25,
                warehouse_id: Some(1),
                status: Some(DocumentStatus::Posted),
                search: Some("Phiếu + nhập"),
            },
        )
        .await
    });
    let request = server.next("GET /api/v1/goods-receipts?pageNumber=2&pageSize=25&warehouseId=1&status=Posted&search=Phi%E1%BA%BFu+%2B+nh%E1%BA%ADp").await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":{
            "items":[posted["data"]],"pageNumber":2,"pageSize":25,"totalCount":"9007199254740993"
        }}),
    );
    assert_eq!(
        page.await.unwrap().unwrap().total_count.as_str(),
        "9007199254740993"
    );

    let read = client.clone();
    let owner = scope.clone();
    let employees =
        spawn(async move { receipt::lookup_employees(&read, generation, &owner, None, 10).await });
    let request = server
        .next("GET /api/v1/catalog/employees/lookup?limit=10")
        .await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":[
            {"id":2,"code":"E02","name":"Lan","isActive":true},
            {"id":3,"code":"E03","name":"Lan","isActive":true}
        ]}),
    );
    let employees = employees.await.unwrap().unwrap();
    assert_eq!(employees[0].name, employees[1].name);
    assert_ne!(employees[0].id, employees[1].id);

    let balances = spawn(async move {
        receipt::inventory_balances(
            &client,
            generation,
            &scope,
            receipt::InventoryBalancesQuery {
                warehouse_id: Some(1),
                product_id: Some(7),
                ..Default::default()
            },
        )
        .await
    });
    let request = server
        .next("GET /api/v1/inventory/balances?pageNumber=1&pageSize=25&warehouseId=1&productId=7")
        .await;
    let stock = serde_json::from_str(include_str!(
        "../../../contracts/fixtures/web3-v1/balances-response.json"
    ))
    .unwrap();
    request.respond("200 OK", "", &stock);
    let balances = balances.await.unwrap().unwrap();
    assert_eq!(balances.items[0].quantity.as_str(), "16.0000");
    assert_eq!(balances.items[0].inventory_value.as_str(), "240.0000");
    assert_eq!(
        balances.items[0]
            .average_unit_cost
            .as_ref()
            .unwrap()
            .as_str(),
        "15.00000000"
    );
    server.no_requests().await;
}

#[tokio::test]
async fn receipt_writes_carry_original_versions_and_distinct_acknowledgements() {
    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let generation = session.generation;
    let scope = session.scope.unwrap();
    let linked = DraftId::parse("aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeedddd").unwrap();
    let mut create = decode_object::<receipt::ReceiptCreateRequest>(CREATE_BODY).unwrap();
    create.lines[0].quantity = InputDecimal::try_from("01.25".to_owned()).unwrap();
    let mut original: Value = serde_json::from_str(CREATE_BODY).unwrap();
    original["lines"][0]["quantity"] = json!("01.25");
    let (mutation, prepared) = FrozenReceiptMutation::new(
        scope.clone(),
        RecoveryProtocol::Web5,
        Some(linked),
        ReceiptMutation::Create(create),
    )
    .unwrap();
    assert_eq!(prepared.record().draft_id(), Some(linked));
    assert_eq!(
        prepared.record().journal_kind(),
        Some(OperationKind::ReceiptCreate)
    );
    let writer = client.clone();
    let outcome = spawn(async move {
        mutation
            .dispatch(&prepared.admit(), &writer, generation)
            .await
    });
    let sent = server.next("POST /api/v1/goods-receipts").await;
    check_write(&server.origin, &sent, original);
    sent.respond("200 OK", "", &serde_json::from_str(CREATE_ACK).unwrap());
    let ReceiptMutationAck::Draft(created) = outcome.await.unwrap().unwrap() else {
        panic!("expected create draft");
    };
    assert_eq!(created.lines[0].receipt_line_id.get(), 9007199254740994);
    assert_eq!(created.lines[0].quantity.as_str(), "1.2500");
    let update = decode_object::<receipt::ReceiptUpdateRequest>(UPDATE_BODY).unwrap();
    assert_eq!(update.expected_version, created.version);
    let (mutation, prepared) = FrozenReceiptMutation::new(
        scope.clone(),
        RecoveryProtocol::Web5,
        Some(linked),
        ReceiptMutation::Update {
            id: RECEIPT_ID,
            body: update,
        },
    )
    .unwrap();
    let writer = client.clone();
    let outcome = spawn(async move {
        mutation
            .dispatch(&prepared.admit(), &writer, generation)
            .await
    });
    let sent = server
        .next("PUT /api/v1/goods-receipts/9007199254740993/draft")
        .await;
    check_write(
        &server.origin,
        &sent,
        serde_json::from_str(UPDATE_BODY).unwrap(),
    );
    sent.respond("200 OK", "", &serde_json::from_str(UPDATE_ACK).unwrap());
    let ReceiptMutationAck::Draft(updated) = outcome.await.unwrap().unwrap() else {
        panic!("expected updated draft");
    };
    assert_eq!(updated.lines[0].receipt_line_id.get(), 9007199254740996);
    assert_eq!(updated.lines[1].receipt_line_id.get(), 9007199254740997);
    assert_ne!(updated.version, created.version);

    let version = updated.version;
    let (mutation, prepared) = FrozenReceiptMutation::new(
        scope,
        RecoveryProtocol::Web5,
        Some(linked),
        ReceiptMutation::Post {
            id: RECEIPT_ID,
            body: receipt::ReceiptPostRequest {
                expected_version: version.clone(),
            },
        },
    )
    .unwrap();
    let outcome = spawn(async move {
        mutation
            .dispatch(&prepared.admit(), &client, generation)
            .await
    });
    let sent = server
        .next("POST /api/v1/goods-receipts/9007199254740993/post")
        .await;
    check_write(
        &server.origin,
        &sent,
        json!({"expectedVersion":version.as_str()}),
    );
    sent.respond("200 OK", "", &serde_json::from_str(POST_ACK).unwrap());
    let ReceiptMutationAck::Posted(posted) = outcome.await.unwrap().unwrap() else {
        panic!("expected posted ACK");
    };
    assert_eq!(posted.receipt_id.get(), RECEIPT_ID);
    assert_eq!(
        posted.posted_at_utc.as_str(),
        "2026-11-01T02:03:04.1234567Z"
    );
    server.no_requests().await;
}

#[tokio::test]
async fn stale_receipt_version_preserves_dispatched_conflict_and_never_retries() {
    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let (mutation, prepared) = FrozenReceiptMutation::new(
        session.scope.unwrap(),
        RecoveryProtocol::Web5,
        None,
        ReceiptMutation::Post {
            id: RECEIPT_ID,
            body: receipt::ReceiptPostRequest {
                expected_version: ReceiptVersion::try_from("AAAAAAAAAAE=".to_owned()).unwrap(),
            },
        },
    )
    .unwrap();
    let result = spawn(async move {
        mutation
            .dispatch(&prepared.admit(), &client, session.generation)
            .await
    });
    let request = server
        .next("POST /api/v1/goods-receipts/9007199254740993/post")
        .await;
    request.respond(
        "409 Conflict",
        "",
        &error("GoodsReceipt.ConcurrencyConflict"),
    );
    let failure = result.await.unwrap().unwrap_err();
    assert_eq!(failure.error, ClientError::Conflict);
    assert_eq!(failure.delivery, Delivery::Response(409));
    assert_eq!(
        failure.host_code(),
        Some("GoodsReceipt.ConcurrencyConflict")
    );
    server.no_requests().await;
}

fn check_write(origin: &str, request: &Exchange, expected_body: Value) {
    request.bearer("mockBearerOne");
    assert!(request.headers["origin"] == origin);
    assert!(request.headers.contains_key("idempotency-key"));
    assert_eq!(request.headers["x-mydmsvn-deployment-epoch"], EPOCH);
    assert!(
        !request
            .headers
            .contains_key("x-mydmsvn-operation-fingerprint")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&request.body).unwrap(),
        expected_body
    );
}
