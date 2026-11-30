use client_core::recovery::{PendingKind, StoredPending};
use serde_json::json;

use super::*;
use crate::web5::decode_resolution;

const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../contracts/fixtures");
const RECEIPT_POST: &str =
    include_str!("../../../contracts/fixtures/web4-v1/receipt-post-status.json");
const RECEIPT_TERMINAL: &str =
    include_str!("../../../contracts/fixtures/web5-resolution-v1/receipt-post-not-executed.json");

fn fixture(group: &str, name: &str) -> String {
    std::fs::read_to_string(format!("{CORPUS}/{group}/{name}.json")).unwrap()
}

fn pending(raw: &str, protocol: RecoveryProtocol) -> PendingWrite {
    let payload: Value = serde_json::from_str(raw).unwrap();
    let data = &payload["data"];
    let kind = serde_json::from_value(data["operationKind"].clone()).unwrap();
    PendingWrite::restore(StoredPending {
        scope: Scope::from_verified_context(
            "https://fixture.invalid",
            data["deploymentEpoch"].as_str().unwrap(),
            42,
        )
        .unwrap(),
        operation_id: data["operationId"].as_str().unwrap(),
        protocol,
        kind: PendingKind::Journal(kind),
        method: data["method"].as_str().unwrap(),
        route_scope: data["routeScope"].as_str().unwrap(),
        target_id: data["requestTargetId"]
            .as_str()
            .map(|value| value.parse().unwrap()),
        fingerprint: data["requestFingerprint"].as_str().unwrap().to_owned(),
        draft_id: None,
        readback_code: None,
    })
    .unwrap()
}

#[test]
fn all_six_frozen_commits_mint_permits_for_the_exact_original_record() {
    for name in [
        "sales-create",
        "sales-update",
        "sales-post",
        "receipt-create",
        "receipt-update",
        "receipt-post",
    ] {
        let status = fixture("web4-v1", &format!("{name}-status"));
        let record = pending(&status, RecoveryProtocol::Web4);
        let outcome =
            decode_acknowledgement(&record, &fixture("web4-v1", &format!("{name}-response")))
                .unwrap();
        let RecoveryResult::Committed(resolved) = decode_status(&record, &status).unwrap() else {
            panic!("{name} must be committed");
        };
        assert_eq!(outcome.document_id(), resolved.outcome().document_id());
        assert_eq!(resolved.into_parts().1.record(), &record);
        let committed = fixture("web5-resolution-v1", &format!("{name}-committed"));
        let record = pending(&status, RecoveryProtocol::Web5);
        let RecoveryResult::Committed(resolved) = decode_resolution(&record, &committed).unwrap()
        else {
            panic!("{name} must be committed");
        };
        assert_eq!(resolved.into_parts().1.record(), &record);
    }
}

#[test]
fn status_and_resolution_preserve_nonsettling_states_and_reject_wrong_profiles() {
    for (state, unknown) in [
        ("result-expired", UnknownReason::Expired),
        ("result-unavailable", UnknownReason::Unavailable),
    ] {
        let status = fixture("web4-v1", &format!("status-{state}"));
        let record = pending(&status, RecoveryProtocol::Web4);
        let headers = status_headers(&record);
        assert_eq!(headers.len(), 2);
        assert_eq!(
            headers[EPOCH],
            record.scope().deployment_epoch().to_string()
        );
        assert_eq!(headers[FINGERPRINT], record.fingerprint());
        assert!(!headers.contains_key(IDEMPOTENCY_KEY));
        assert!(
            matches!(decode_status(&record, &status).unwrap(), RecoveryResult::Unknown(observed) if observed == unknown)
        );
        assert!(decode_resolution(&record, &status).is_err());
    }
    for (state, unknown) in [
        ("result-expired", UnknownReason::Expired),
        ("result-unavailable", UnknownReason::Unavailable),
        ("indeterminate", UnknownReason::Indeterminate),
    ] {
        let resolution = fixture("web5-resolution-v1", &format!("receipt-post-{state}"));
        let record = pending(&resolution, RecoveryProtocol::Web5);
        assert!(
            matches!(decode_resolution(&record, &resolution).unwrap(), RecoveryResult::Unknown(observed) if observed == unknown)
        );
        assert!(decode_status(&record, &resolution).is_err());
    }
}

#[test]
fn changed_identity_envelope_shape_or_ack_cannot_settle() {
    let raw = fixture("web5-resolution-v1", "receipt-post-committed");
    let record = pending(&raw, RecoveryProtocol::Web5);
    let payload: Value = serde_json::from_str(&raw).unwrap();
    for (field, bad) in [
        ("contractVersion", json!("web4-v1")),
        (
            "deploymentEpoch",
            json!("22222222-1111-4333-8444-555555555555"),
        ),
        ("actorUserId", json!(43)),
        ("actorUserId", json!("42")),
        ("operationId", json!("AAAAAAAA-BBBB-4CCC-8DDD-EEEEEEEEEEEE")),
        ("operationKind", json!("Sales.Post")),
        ("method", json!("PUT")),
        (
            "routeScope",
            json!("/api/v1/goods-receipts/9007199254740993/post"),
        ),
        ("requestTargetId", json!(9007199254740993_i64)),
        ("requestTargetId", Value::Null),
        ("requestFingerprint", json!("a".repeat(64))),
        ("state", json!("NOT_EXECUTED")),
        ("outcome", Value::Null),
        ("terminal", json!({})),
    ] {
        let mut changed = payload.clone();
        changed["data"][field] = bad;
        assert!(
            decode_resolution(&record, &changed.to_string()).is_err(),
            "{field}"
        );
    }
    for field in ["requestTargetId", "outcome", "terminal"] {
        let mut changed = payload.clone();
        changed["data"].as_object_mut().unwrap().remove(field);
        assert!(
            decode_resolution(&record, &changed.to_string()).is_err(),
            "{field}"
        );
    }
    for (field, bad) in [
        ("receiptId", json!("9007199254740994")),
        ("status", json!("Draft")),
        ("version", json!("AAAAAAAAAAE=")),
        ("postedAtUtc", json!("2026-10-31T03:00:00+00:00")),
    ] {
        let mut changed = payload.clone();
        changed["data"]["outcome"]["data"][field] = bad;
        assert!(
            decode_resolution(&record, &changed.to_string()).is_err(),
            "{field}"
        );
    }
    let duplicate = raw.replace(
        r#""state": "COMMITTED","#,
        r#""state": "COMMITTED", "\u0073tate": "COMMITTED","#,
    );
    assert!(decode_resolution(&record, &duplicate).is_err());
    let duplicate = raw.replace(
        r#""receiptId": "9007199254740993","#,
        r#""receiptId": "9007199254740993", "\u0072eceiptId": "9007199254740993","#,
    );
    assert!(decode_resolution(&record, &duplicate).is_err());

    let four = pending(RECEIPT_POST, RecoveryProtocol::Web4);
    let changed = RECEIPT_POST.replace(
        r#""state": "COMMITTED","#,
        r#""state": "COMMITTED", "terminal": null,"#,
    );
    assert!(decode_status(&four, &changed).is_err());
}

#[test]
fn malformed_saved_drafts_do_not_count_as_original_outcomes() {
    let status = fixture("web4-v1", "sales-create-status");
    let record = pending(&status, RecoveryProtocol::Web4);
    let raw = fixture("web4-v1", "sales-create-response");
    let response: Value = serde_json::from_str(&raw).unwrap();
    for (field, value) in [
        ("productDisplayName", Value::Null),
        ("qty", json!("0.0000")),
        ("lineNo", json!(2)),
        ("postedUnitCost", Value::Null),
        ("lineAmount", json!("0.0000")),
    ] {
        let mut altered = response.clone();
        altered["data"]["lines"][0][field] = value;
        assert!(
            decode_acknowledgement(&record, &altered.to_string()).is_err(),
            "{field}"
        );
    }
    let status = fixture("web4-v1", "receipt-create-status");
    let record = pending(&status, RecoveryProtocol::Web4);
    let raw = fixture("web4-v1", "receipt-create-response");
    let mut response: Value = serde_json::from_str(&raw).unwrap();
    response["data"]["lines"][1]["productId"] = response["data"]["lines"][0]["productId"].clone();
    assert!(decode_acknowledgement(&record, &response.to_string()).is_err());
}

#[test]
fn terminal_evidence_requires_the_same_record_and_a_matching_fresh_baseline() {
    let record = pending(RECEIPT_TERMINAL, RecoveryProtocol::Web5);
    let RecoveryResult::NotExecuted(proof) = decode_resolution(&record, RECEIPT_TERMINAL).unwrap()
    else {
        panic!("expected a terminal certificate");
    };
    assert_eq!(
        proof.certificate().decided_at_utc(),
        "2026-11-02T09:10:11.1234567Z"
    );
    let baseline = AuthorizedBaseline::verified(
        &record,
        proof.certificate(),
        record.scope(),
        OperationKind::ReceiptPost,
        record.target_id(),
    )
    .unwrap();
    let other = pending(
        &RECEIPT_TERMINAL.replace(
            "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeef",
        ),
        RecoveryProtocol::Web5,
    );
    assert!(proof.authorize(&other, &baseline).is_none());
    assert_eq!(
        proof.authorize(&record, &baseline).unwrap().record(),
        &record
    );

    let original: Value = serde_json::from_str(RECEIPT_TERMINAL).unwrap();
    for (name, value) in [
        ("decisionId", json!("77777777-7777-3777-8777-777777777777")),
        ("caseId", json!("unsafe/value")),
        ("caseId", json!("x".repeat(129))),
        ("decidedAtUtc", json!("2026-11-02T09:10:11Z")),
        ("decidedAtUtc", json!("2026-02-29T09:10:11.1234567Z")),
    ] {
        let mut changed = original.clone();
        changed["data"]["terminal"][name] = value;
        assert!(
            decode_resolution(&record, &changed.to_string()).is_err(),
            "{name}"
        );
    }
}
