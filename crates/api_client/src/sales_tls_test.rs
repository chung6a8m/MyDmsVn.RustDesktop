use client_core::recovery::RecoveryProtocol;

use super::*;
use crate::sales::{
    self, DocumentStatus, FrozenSalesMutation, SalesListQuery, SalesMutation, SalesMutationAck,
};

const SALE_ID: i64 = i64::MAX;
const UPDATE: &str = include_str!("../../../contracts/fixtures/web4-v1/sales-update-request.json");
const UPDATE_ACK: &str =
    include_str!("../../../contracts/fixtures/web4-v1/sales-update-response.json");
const POST: &str = include_str!("../../../contracts/fixtures/web4-v1/sales-post-request.json");
const POST_ACK: &str = include_str!("../../../contracts/fixtures/web4-v1/sales-post-response.json");

#[tokio::test]
async fn sales_reads_keep_cursor_opaque_and_preserve_server_posted_values() {
    let (mut server, client) = Mock::start().await;
    let view = sign_in(&client, &mut server, 300).await;
    let generation = view.generation;
    let scope = view.scope.unwrap();
    let read = client.clone();
    let owner = scope.clone();
    let capabilities = spawn(async move { sales::capabilities(&read, generation, &owner).await });
    server
        .next("GET /api/v1/auth/capabilities?feature=sales")
        .await
        .respond(
            "200 OK",
            "",
            &serde_json::from_str(include_str!(
                "../../../contracts/fixtures/web3-v1/capabilities-sales-response.json"
            ))
            .unwrap(),
        );
    let capabilities = capabilities.await.unwrap().unwrap();
    assert!(!capabilities.read && capabilities.write && capabilities.post);

    let read = client.clone();
    let owner = scope.clone();
    let cursor = sales::SalesCursor::try_from("opaque+/=%".to_owned()).unwrap();
    let page = spawn(async move {
        sales::list(
            &read,
            generation,
            &owner,
            SalesListQuery {
                from_date: Some("2024-02-29"),
                customer_id: Some(101),
                status: Some(DocumentStatus::Posted),
                search: Some("Phiếu + bán"),
                cursor: Some(&cursor),
                ..Default::default()
            },
        )
        .await
    });
    server.next("GET /api/v1/sales-receipts?fromDate=2024-02-29&customerId=101&status=Posted&search=Phi%E1%BA%BFu+%2B+b%C3%A1n&pageSize=25&cursor=opaque%2B%2F%3D%25").await.respond(
        "200 OK", "", &serde_json::from_str(include_str!("../../../contracts/fixtures/web2-v1/sales-list-response.json")).unwrap(),
    );
    assert_eq!(page.await.unwrap().unwrap().items[0].sale_id.get(), SALE_ID);

    let detail = spawn(async move { sales::get(&client, generation, &scope, SALE_ID).await });
    server
        .next("GET /api/v1/sales-receipts/9223372036854775807")
        .await
        .respond(
            "200 OK",
            "",
            &serde_json::from_str(include_str!(
                "../../../contracts/fixtures/web2-v1/sales-get-posted-response.json"
            ))
            .unwrap(),
        );
    let detail = detail.await.unwrap().unwrap();
    assert_eq!(detail.gross_profit.unwrap().as_str(), "-0.7500");
    assert_eq!(
        detail.lines[2].posted_unit_cost.as_ref().unwrap().as_str(),
        "1.00000001"
    );
    assert!(!detail.lines[2].product_is_active && detail.lines[2].is_gift);
}

#[tokio::test]
async fn sales_update_preserves_existing_line_ids_and_rejects_mismatching_ack() {
    let (mut server, client) = Mock::start().await;
    let view = sign_in(&client, &mut server, 300).await;
    let generation = view.generation;
    let scope = view.scope.unwrap();
    for wrong_id in [true, false] {
        let mut body: Value = serde_json::from_str(UPDATE).unwrap();
        body["lines"][2]["saleLineId"] = json!("0");
        let mutation = SalesMutation::Update {
            id: SALE_ID,
            body: decode_object(&body.to_string()).unwrap(),
        };
        let (frozen, prepared) =
            FrozenSalesMutation::new(scope.clone(), RecoveryProtocol::Web5, None, mutation)
                .unwrap();
        let writer = client.clone();
        let pending = spawn(async move {
            frozen
                .dispatch(&prepared.admit(), &writer, generation)
                .await
        });
        let sent = server
            .next("PUT /api/v1/sales-receipts/9223372036854775807/draft")
            .await;
        sent.bearer("mockBearerOne");
        assert_eq!(serde_json::from_slice::<Value>(&sent.body).unwrap(), body);
        let mut response: Value = serde_json::from_str(UPDATE_ACK).unwrap();
        if wrong_id {
            response["data"]["lines"][0]["saleLineId"] = json!("5");
        }
        sent.respond("200 OK", "", &response);
        let response = pending.await.unwrap();
        if wrong_id {
            assert_eq!(response.unwrap_err().delivery, Delivery::Response(200));
        } else {
            let SalesMutationAck::Draft(updated) = response.unwrap() else {
                panic!("expected Sales draft");
            };
            assert_eq!(updated.version.as_str(), "AAAAAAAAAAI=");
            assert_eq!(updated.lines[2].sale_line_id.get(), SALE_ID);
        }
    }

    let mutation = SalesMutation::Post {
        id: SALE_ID,
        body: decode_object(POST).unwrap(),
    };
    let (frozen, prepared) =
        FrozenSalesMutation::new(scope, RecoveryProtocol::Web5, None, mutation).unwrap();
    let pending = spawn(async move {
        frozen
            .dispatch(&prepared.admit(), &client, generation)
            .await
    });
    server
        .next("POST /api/v1/sales-receipts/9223372036854775807/post")
        .await
        .respond("200 OK", "", &serde_json::from_str(POST_ACK).unwrap());
    let SalesMutationAck::Posted(posted) = pending.await.unwrap().unwrap() else {
        panic!("expected Sales post");
    };
    assert_eq!(posted.version.as_str(), "AAAAAAAAAAM=");
    server.no_requests().await;
}

#[tokio::test]
async fn stale_sales_post_is_dispatched_once_and_keeps_the_safe_conflict_code() {
    let (mut server, client) = Mock::start().await;
    let view = sign_in(&client, &mut server, 300).await;
    let body = decode_object(POST).unwrap();
    let mutation = SalesMutation::Post { id: SALE_ID, body };
    let (frozen, prepared) =
        FrozenSalesMutation::new(view.scope.unwrap(), RecoveryProtocol::Web5, None, mutation)
            .unwrap();
    let pending = spawn(async move {
        frozen
            .dispatch(&prepared.admit(), &client, view.generation)
            .await
    });
    let sent = server
        .next("POST /api/v1/sales-receipts/9223372036854775807/post")
        .await;
    assert_eq!(
        serde_json::from_slice::<Value>(&sent.body).unwrap(),
        serde_json::from_str::<Value>(POST).unwrap()
    );
    assert!(sent.headers.contains_key("idempotency-key"));
    assert_eq!(sent.headers["x-mydmsvn-deployment-epoch"], EPOCH);
    sent.respond(
        "409 Conflict",
        "",
        &error("SalesReceipt.ConcurrencyConflict"),
    );
    let failure = pending.await.unwrap().unwrap_err();
    assert_eq!(failure.error, ClientError::Conflict);
    assert_eq!(failure.delivery, Delivery::Response(409));
    assert_eq!(
        failure.host_code(),
        Some("SalesReceipt.ConcurrencyConflict")
    );
    server.no_requests().await;
}
