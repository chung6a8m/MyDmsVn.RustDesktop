use api_client::dto::*;
use api_client::fingerprint::{OperationIntent, OperationKind};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../contracts/fixtures");

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{CORPUS}/{name}.json")).unwrap_or_else(|error| {
        panic!("{name}: {error}");
    })
}

fn round_trip<T: Serialize + DeserializeOwned>(name: &str) -> T {
    let raw = fixture(name);
    let decoded = decode_object::<T>(&raw).unwrap_or_else(|error| panic!("{name}: {error}"));
    let serialized = serde_json::to_value(&decoded).unwrap();
    assert_eq!(
        serialized,
        serde_json::from_str::<Value>(&raw).unwrap(),
        "{name}"
    );
    decoded
}

#[test]
fn canonical_document_requests_keep_their_individual_allowlists() {
    round_trip::<SalesCreateRequest>("web2-v1/sales-create-request");
    round_trip::<SalesUpdateRequest>("web2-v1/sales-update-request");
    round_trip::<SalesPostRequest>("web2-v1/sales-post-request");
    round_trip::<ReceiptCreateRequest>("web3-v1/receipt-create-request");
    round_trip::<ReceiptUpdateRequest>("web3-v1/receipt-update-request");
    round_trip::<ReceiptPostRequest>("web3-v1/receipt-post-request");

    let receipt: Value = serde_json::from_str(&fixture("web3-v1/receipt-create-request")).unwrap();
    for (path, invalid) in [
        ("/warehouseId", json!("1")),
        ("/receiptDate", json!("2023-02-29")),
        ("/receiptDate", json!("2024-02-29T00:00:00Z")),
        ("/receiptDate", json!("0001-01-01")),
        ("/lines/0/quantity", json!(1.25)),
        ("/lines/0/quantity", json!("0.0000")),
        ("/lines/0/unitCost", json!("0.00000001")),
        ("/lines", json!([])),
    ] {
        let mut mutated = receipt.clone();
        *mutated.pointer_mut(path).unwrap() = invalid;
        assert!(
            serde_json::from_value::<ReceiptCreateRequest>(mutated).is_err(),
            "{path}"
        );
    }
    let mut injected = receipt.clone();
    injected["lines"][0]["receiptLineId"] = json!("9007199254740993");
    assert!(serde_json::from_value::<ReceiptCreateRequest>(injected).is_err());

    let sales: Value = serde_json::from_str(&fixture("web2-v1/sales-create-request")).unwrap();
    let mut wrong_line_id = sales;
    for invalid in [json!(0), json!("00"), json!("9007199254740993")] {
        wrong_line_id["lines"][0]["saleLineId"] = invalid;
        assert!(serde_json::from_value::<SalesCreateRequest>(wrong_line_id.clone()).is_err());
    }
    assert!(
        serde_json::from_str::<ReceiptPostRequest>(
            r#"{"expectedVersion":"AAAAAAAAAAE=","expectedVersion":"AAAAAAAAAAE="}"#
        )
        .is_err()
    );
    let update: SalesUpdateRequest =
        serde_json::from_str(&fixture("web2-v1/sales-update-request")).unwrap();
    assert_eq!(update.lines[0].sale_line_id.as_str(), "9007199254740993");
}

#[test]
fn responses_keep_fixed_scale_nulls_and_forwarded_tokens() {
    for action in ["create", "update", "get-draft", "get-posted"] {
        round_trip::<Success<ReceiptDetail>>(&format!("web3-v1/receipt-{action}-response"));
        round_trip::<Success<SalesDetail>>(&format!("web2-v1/sales-{action}-response"));
    }
    round_trip::<Success<SalesList>>("web2-v1/sales-list-response");
    round_trip::<Success<SalesList>>("web2-v1/sales-list-empty-response");
    round_trip::<Success<Web3Page<StockBalance>>>("web3-v1/balances-zero-response");
    round_trip::<Success<Web3Page<StockCard>>>("web3-v1/stock-card-response");
    let balances = round_trip::<Success<Web3Page<StockBalance>>>("web3-v1/balances-response");
    assert_eq!(
        balances.data.items[0]
            .average_unit_cost
            .as_ref()
            .unwrap()
            .as_str(),
        "15.00000000"
    );

    let receipt: Value =
        serde_json::from_str(&fixture("web3-v1/receipt-get-draft-response")).unwrap();
    for member in [
        "note",
        "postedAtUtc",
        "warehouseDisplayName",
        "employeeDisplayName",
    ] {
        let mut missing = receipt.clone();
        missing["data"].as_object_mut().unwrap().remove(member);
        assert!(
            serde_json::from_value::<Success<ReceiptDetail>>(missing).is_err(),
            "{member}"
        );
    }
    let mut receipt = receipt;
    receipt["data"]["unexpected"] = json!(true);
    assert!(serde_json::from_value::<Success<ReceiptDetail>>(receipt).is_err());
    let mut sales: Value =
        serde_json::from_str(&fixture("web2-v1/sales-get-posted-response")).unwrap();
    sales["data"]["lines"][0]["postedUnitCost"] = json!("0.12345678");
    assert!(serde_json::from_value::<Success<SalesDetail>>(sales.clone()).is_ok());
    sales["data"]["lines"][0]["postedUnitCost"] = json!("0.123456789");
    assert!(serde_json::from_value::<Success<SalesDetail>>(sales).is_err());
    for invalid in [
        json!("2024-02-29T00:00:00+00:00"),
        json!("2024-02-29T00:00:00.12345678Z"),
        json!("2024-02-29T24:00:00Z"),
    ] {
        assert!(serde_json::from_value::<UtcInstant>(invalid).is_err());
    }
    for invalid in [
        json!(9007199254740993_i64),
        json!("09007199254740993"),
        json!("9223372036854775808"),
    ] {
        assert!(serde_json::from_value::<DocumentId>(invalid).is_err());
    }
}

#[test]
fn authentication_catalog_and_security_use_json_integers_in_their_own_ranges() {
    round_trip::<LoginRequest>("web2-v1/auth-login-request");
    round_trip::<Success<Logout>>("web2-v1/auth-logout-response");
    round_trip::<Success<Capabilities>>("web2-v1/auth-capabilities-response");
    let session = round_trip::<Success<Authenticated>>("web2-v1/auth-token-response");
    assert_eq!(session.data.user.user_id.get(), i32::MAX);
    round_trip::<ProductSaveRequest>("native/catalog-product-save-request");
    let request = round_trip::<SecurityMutationRequest>("native/security-mutation-request");
    assert_eq!(
        request.expected_revision.unwrap().get(),
        9007199254740993_i64
    );

    for raw in [
        r#"{"target":1,"operation":2,"expectedRevision":"9007199254740993"}"#,
        r#"{"target":1,"operation":2,"expectedRevision":-1}"#,
        r#"{"target":1,"operation":2,"expectedRevision":9223372036854775808}"#,
        r#"{"target":1,"operation":2,"expectedRevision":9007199254740993.0}"#,
        r#"{"target":1,"operation":2,"expectedRevision":9e2}"#,
        r#"{"target":1,"operation":2,"actorUserId":2}"#,
    ] {
        assert!(
            serde_json::from_str::<SecurityMutationRequest>(raw).is_err(),
            "{raw}"
        );
    }
    assert!(serde_json::from_value::<PositiveInt32>(json!("123")).is_err());
    assert!(serde_json::from_value::<PositiveInt32>(json!(2147483648_i64)).is_err());
    assert!(
        serde_json::from_str::<ProductSaveRequest>(
            r#"{"code":"P1","name":"Product","unit":"kg","isActive":true}"#
        )
        .is_err()
    );
}

#[test]
fn error_envelopes_preserve_codes_correlation_and_optional_field() {
    for (name, code) in [
        ("web2-v1/error-400", "ValidationError"),
        ("web2-v1/error-401", "Auth.Unauthorized"),
        ("web2-v1/error-403", "Auth.Forbidden"),
        ("web2-v1/error-409", "SalesReceipt.ConcurrencyConflict"),
        (
            "web3-v1/error-409-stale-version",
            "GoodsReceipt.ConcurrencyConflict",
        ),
        (
            "web4-v1/error-operation-notobserved",
            "Operation.NotObserved",
        ),
        (
            "web5-resolution-v1/error-operation-unavailable",
            "Operation.Unavailable",
        ),
    ] {
        let failure = round_trip::<Failure>(name);
        assert_eq!(failure.error.code, code);
        assert!(
            failure
                .error
                .correlation_id
                .as_ref()
                .is_some_and(|id| !id.is_empty())
        );
        assert!(serde_json::from_str::<Success<Value>>(&fixture(name)).is_err());
    }
    let failure = round_trip::<Failure>("web2-v1/error-400");
    assert_eq!(
        failure.error.details[0].field.as_deref(),
        Some("lines[1].qty")
    );
    assert_eq!(failure.error.details[1].field, None);

    let transcript: Value =
        serde_json::from_str(&fixture("native/net48-catalog-security-transcript")).unwrap();
    for row in transcript.as_array().unwrap() {
        assert!(row["headers"].get("Set-Cookie").is_none());
        if row["status"] == 200 {
            serde_json::from_value::<Success<Value>>(row["body"].clone()).unwrap();
        } else {
            let failure = serde_json::from_value::<Failure>(row["body"].clone()).unwrap();
            assert_eq!(
                failure.error.correlation_id.as_deref(),
                row["headers"]["X-Correlation-ID"].as_str()
            );
        }
    }
}

#[test]
fn exact_document_scalars_and_distinct_acknowledgements() {
    let receipt: Success<ReceiptPost> =
        serde_json::from_str(&fixture("web3-v1/receipt-post-response")).unwrap();
    assert_eq!(receipt.data.receipt_id.get(), 9007199254740993);
    let sales: Success<SalesPost> =
        serde_json::from_str(&fixture("web2-v1/sales-post-response")).unwrap();
    assert_eq!(sales.data.sale_id.get(), i64::MAX);
    assert!(
        serde_json::from_str::<Success<ReceiptPost>>(&fixture("web2-v1/sales-post-response"))
            .is_err()
    );
    let price: InputDecimal<15, false> = serde_json::from_str(r#""999999999999999.9999""#).unwrap();
    assert_eq!(price.as_str(), "999999999999999.9999");
    let invalid_prices = [
        json!(12.5),
        json!("1.00001"),
        json!("1e2"),
        json!("1000000000000000"),
    ];
    for invalid in invalid_prices {
        assert!(serde_json::from_value::<InputDecimal<15, false>>(invalid).is_err());
    }
}

#[test]
fn preserves_opaque_values_with_field_specific_validation() {
    let odd = " AAAAAAAAAAE=\t";
    let sales = serde_json::from_value::<SalesVersion>(json!(odd)).unwrap();
    assert_eq!(sales.as_str(), odd);
    assert!(serde_json::from_value::<ReceiptVersion>(json!(odd)).is_err());
    assert!(serde_json::from_value::<ReceiptVersion>(json!("AAAAAAAAAAF=")).is_err());
    let vectors: Value = serde_json::from_str(&fixture("web2-v1/opaque-cursor-vectors")).unwrap();
    let cursor = serde_json::from_value::<SalesCursor>(vectors["nextCursor"].clone()).unwrap();
    assert_eq!(serde_json::to_value(cursor).unwrap(), vectors["nextCursor"]);
    for invalid in [json!(""), json!(11), json!("x".repeat(4097))] {
        assert!(serde_json::from_value::<SalesCursor>(invalid).is_err());
    }
}

#[test]
fn matches_independently_frozen_canonical_bytes_and_hashes() {
    let document: Value = serde_json::from_str(&fixture("web4-v1/fingerprint-vectors")).unwrap();
    let vectors = document["vectors"].as_array().unwrap();
    assert_eq!(vectors.len(), 24);
    for vector in vectors {
        let name = vector["name"].as_str().unwrap();
        let original = &vector["intent"];
        let kind: OperationKind =
            serde_json::from_value(original["operationKind"].clone()).unwrap();
        assert_eq!(kind.method(), original["method"]);
        assert_eq!(kind.route_scope(), original["routeScope"]);
        let target = serde_json::from_value(original["requestTargetId"].clone()).unwrap();
        let intent = OperationIntent::parse(kind, target, &original["body"].to_string()).unwrap();
        assert_eq!(intent.canonical_json(), vector["canonical"], "{name}");
        assert_eq!(intent.fingerprint(), vector["sha256"], "{name}");
    }
}

#[test]
fn fingerprint_rejects_non_contract_body_shapes() {
    for raw in [
        r#"["AAAAAAAAAAE="]"#,
        r#"{"expectedVersion":"AAAAAAAAAAE=","note":null}"#,
        r#"{"expectedVersion":"AAAAAAAAAAE=","expectedVersion":"AAAAAAAAAAE="}"#,
    ] {
        let target = DocumentId::try_from("1".to_owned()).unwrap();
        assert!(OperationIntent::parse(OperationKind::ReceiptPost, Some(target), raw).is_err());
    }
    assert!(
        OperationIntent::parse(
            OperationKind::ReceiptPost,
            None,
            r#"{"expectedVersion":"AAAAAAAAAAE="}"#
        )
        .is_err()
    );
    assert!(OperationIntent::parse(
        OperationKind::ReceiptCreate,
        None,
        r#"{"receiptDate":"2024-02-29","warehouseId":1,"employeeId":2,"note":null,"lines":[[7,"1.2500","12.3456"]]}"#
    ).is_err());
}

#[test]
fn strict_object_decoders_reject_positional_records_and_false_post_ack() {
    let receipt = fixture("web3-v1/receipt-post-response");
    let ack = decode_success::<ReceiptPost>(&receipt).unwrap();
    assert_eq!(ack.status, PostedStatus::Posted);
    assert!(decode_success::<ReceiptPost>(&receipt.replace("Posted", "Draft")).is_err());
    assert!(
        decode_success::<ReceiptPost>(r#"[[ "7", "Posted", "2024-02-29T00:00:00Z" ]]"#).is_err()
    );
    assert!(
        decode_success::<ReceiptPost>(r#"{"data":["7","Posted","2024-02-29T00:00:00Z"]}"#).is_err()
    );
    assert!(decode_success::<ReceiptPost>(r#"{"data":{"receiptId":"7","\u0072eceiptId":"8","status":"Posted","postedAtUtc":"2024-02-29T00:00:00Z"}}"#).is_err());
    assert!(decode_object::<Failure>(r#"{"error":{"code":"x","message":"bad","details":[["x","bad","field"]],"correlationId":"c"}}"#).is_err());
    let sales = fixture("web2-v1/sales-post-response");
    assert!(decode_success::<SalesPost>(&sales.replace("Posted", "Draft")).is_err());
}

#[test]
fn fixture_hashes_and_openapi_operation_coverage_match_the_baseline() {
    let root = std::path::Path::new(CORPUS).parent().unwrap();
    let read = |name: &str| std::fs::read(root.join(name)).unwrap();
    let baseline: Value = serde_json::from_slice(&read("backend-baseline.json")).unwrap();
    let commit = baseline["backend"]["commit"].as_str().unwrap();
    let repository = baseline["backend"]["repository"].as_str().unwrap();
    assert_eq!(commit, "489c74df3fdee0cad5b31b74dbf5c527e3b53fe5");
    let mut paths = BTreeSet::new();
    let verify = |entry: &Value| {
        let path = entry["file"].as_str().unwrap();
        let bytes = read(path);
        assert_eq!(
            bytes.len() as u64,
            entry["bytes"].as_u64().unwrap(),
            "{path}"
        );
        assert_eq!(
            format!("{:x}", Sha256::digest(bytes)),
            entry["sha256"],
            "{path}"
        );
        path.to_owned()
    };
    let verify_source = |source: &Value| {
        let path = source["path"].as_str().unwrap();
        assert_eq!(source["url"], format!("{repository}/blob/{commit}/{path}"));
        assert_eq!(source["sha256"].as_str().unwrap().len(), 64, "{path}");
        assert!(source["bytes"].as_u64().unwrap() > 0, "{path}");
    };
    for entry in baseline["files"].as_array().unwrap() {
        assert!(paths.insert(verify(entry)));
    }
    for group in baseline["fixtureGroups"].as_array().unwrap() {
        let group_name = group["name"].as_str().unwrap();
        let directory = root.join("fixtures").join(group_name);
        let listed = group["files"].as_array().unwrap();
        assert_eq!(
            std::fs::read_dir(directory).unwrap().count(),
            listed.len(),
            "{group_name}"
        );
        for entry in listed {
            assert!(paths.insert(verify(entry)));
            verify_source(&entry["source"]);
            if entry["derivation"] == "verbatim upstream JSON" {
                assert_eq!(entry["source"]["sha256"], entry["sha256"]);
            }
        }
    }
    for source in baseline["sourceFiles"].as_array().unwrap() {
        verify_source(source);
    }

    let openapi: Value = serde_json::from_slice(&read("openapi/v1-native.json")).unwrap();
    let map: Value = serde_json::from_slice(&read("endpoint-map.json")).unwrap();
    let profiles: Value = serde_json::from_slice(&read("profiles.json")).unwrap();
    for document in [&map, &profiles] {
        assert_eq!(document["backend"]["commit"], commit);
    }
    let actual: BTreeSet<_> = openapi["paths"]
        .as_object()
        .unwrap()
        .iter()
        .flat_map(|(path, operations)| {
            operations
                .as_object()
                .unwrap()
                .keys()
                .filter(|method| {
                    [
                        "get", "put", "post", "delete", "patch", "head", "options", "trace",
                    ]
                    .contains(&method.as_str())
                })
                .map(move |method| (method.to_ascii_uppercase(), path.clone()))
        })
        .collect();
    let routes = map["routes"].as_array().unwrap();
    let mapped: BTreeSet<_> = routes
        .iter()
        .map(|route| {
            (
                route["method"].as_str().unwrap().to_owned(),
                route["path"].as_str().unwrap().replace(":int}", "}"),
            )
        })
        .collect();
    assert_eq!(routes.len(), 57);
    assert_eq!(routes.len(), actual.len());
    assert_eq!(mapped, actual);
    assert_eq!(profiles["clientProtocol"]["automaticRetryOn404"], false);
    assert_eq!(profiles["clientProtocol"]["defaultWeb6Resend"], false);
    assert_eq!(profiles["openApi"]["availableIn"], json!(["Development"]));
}

#[test]
fn frozen_operation_outcomes_keep_identity_and_distinct_meanings() {
    for family in ["receipt", "sales"] {
        for action in ["create", "update", "post"] {
            let name = format!("{family}-{action}");
            let status: Value =
                decode_success(&fixture(&format!("web4-v1/{name}-status"))).unwrap();
            assert_eq!(status["state"], "COMMITTED");
            let request = fixture(&format!("web4-v1/{name}-request"));
            let request_target = serde_json::from_value(status["requestTargetId"].clone()).unwrap();
            let kind = serde_json::from_value(status["operationKind"].clone()).unwrap();
            let intent = OperationIntent::parse(kind, request_target, &request).unwrap();
            assert_eq!(intent.fingerprint(), status["requestFingerprint"], "{name}");
            assert_eq!(kind.route_scope(), status["routeScope"]);
            assert_eq!(kind.method(), status["method"]);
            for (suffix, state) in [
                ("committed", "COMMITTED"),
                ("result-expired", "RESULT_EXPIRED"),
                ("result-unavailable", "RESULT_UNAVAILABLE"),
                ("indeterminate", "INDETERMINATE"),
                ("not-executed", "NOT_EXECUTED"),
            ] {
                let resolution: Value =
                    decode_success(&fixture(&format!("web5-resolution-v1/{name}-{suffix}")))
                        .unwrap();
                assert_eq!(resolution["state"], state);
                for field in [
                    "deploymentEpoch",
                    "operationId",
                    "operationKind",
                    "method",
                    "routeScope",
                    "requestTargetId",
                    "requestFingerprint",
                ] {
                    assert_eq!(resolution[field], status[field], "{name} {field}");
                }
                assert_eq!(resolution["outcome"].is_object(), state == "COMMITTED");
                assert_eq!(resolution["terminal"].is_object(), state == "NOT_EXECUTED");
                if state == "COMMITTED" {
                    assert_eq!(resolution["outcome"], status["outcome"]);
                } else if state == "NOT_EXECUTED" {
                    let timestamp: UtcInstant =
                        serde_json::from_value(resolution["terminal"]["decidedAtUtc"].clone())
                            .unwrap();
                    assert!(timestamp.as_str().ends_with(".1234567Z"));
                }
            }
        }
    }
    for (name, decision) in [
        ("eligibility-allow", "ALLOW"),
        ("eligibility-committed-result-available", "DENY"),
        ("eligibility-receipt-expired", "DENY"),
    ] {
        let eligibility: Value =
            decode_success(&fixture(&format!("web6-resend-eligibility-v1/{name}"))).unwrap();
        assert_eq!(eligibility["decision"], decision);
        assert!(eligibility.get("outcome").is_none());
        assert!(eligibility.get("requestTargetId").is_some());
    }
}
