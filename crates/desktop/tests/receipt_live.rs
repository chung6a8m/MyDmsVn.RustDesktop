#[path = "support/live.rs"]
mod live;

use std::{cell::Cell, path::PathBuf, process::Command};

use api_client::{
    auth::ClientError,
    dto::{DocumentStatus, ReceiptPostRequest},
    receipt::{
        self, FrozenReceiptMutation, InventoryBalancesQuery, ReceiptListQuery, ReceiptMutation,
        ReceiptMutationAck,
    },
    transport::Delivery,
    web4::RecoveryResult,
    web5,
};
use client_core::{
    drafts::{Draft, DraftBody, DraftId, StoredDraft},
    receipt::{ReceiptDraft, ReceiptReference, ReceiptServerBaseline},
    recovery::{Fence, RecoveryProtocol},
};
use mydmsvn_desktop::{
    receipt_workflow::{ReceiptAction, ReceiptResult, ReceiptWorkflow},
    recovery::{Attempt, DispatchResult, WriteGate},
    storage::drafts::DraftStore,
};
use serde_json::json;

const CASE: &str = "live_receipt_lifecycle_conflict_and_post_recovery";

fn seed(key: &str) -> i32 {
    std::env::var(key).unwrap().parse().unwrap()
}

fn receipt(draft: &Draft) -> &ReceiptDraft {
    let DraftBody::Receipt(receipt) = &draft.body else {
        panic!("expected local Receipt")
    };
    receipt
}

fn edit(draft: &mut Draft) -> &mut ReceiptDraft {
    let DraftBody::Receipt(receipt) = &mut draft.body else {
        panic!("expected local Receipt")
    };
    receipt
}

fn reference(id: i32) -> ReceiptReference {
    ReceiptReference {
        id,
        label: format!("Fixture {id}"),
    }
}

fn draft_baseline(stored: &StoredDraft) -> (i64, &str, i64) {
    let receipt = receipt(&stored.draft);
    let Some(ReceiptServerBaseline::Draft {
        receipt_id,
        version,
        lines,
        ..
    }) = receipt.baseline()
    else {
        panic!(
            "the locally committed Draft ACK must have the actual server ID, version and line IDs"
        )
    };
    assert!(receipt.is_synced());
    assert_eq!(lines.len(), 1);
    (*receipt_id, version, lines[0].receipt_line_id)
}

fn ten_thousandths(amount: &str) -> i128 {
    let (whole, places) = amount.split_once('.').unwrap();
    assert_eq!(places.len(), 4);
    whole.parse::<i128>().unwrap() * 10_000 + places.parse::<i128>().unwrap()
}

#[test]
#[ignore = "requires the isolated loopback RD live Host/SQL fixture"]
fn live_receipt_lifecycle_conflict_and_post_recovery() {
    live::require_isolated_mutations();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (client, scope, generation) = live::login(false).await;
        if let Some(root) = std::env::var_os("RD05_RESTART_DIRECTORY") {
            let root = PathBuf::from(root);
            let id = DraftId::parse(&std::env::var("RD05_RESTART_DRAFT").unwrap()).unwrap();
            let operation = std::env::var("RD05_RESTART_OPERATION").unwrap();
            let gate = WriteGate::new(root.join("pending.sqlite3"));
            let workflow = ReceiptWorkflow::new(root.join("workspace.sqlite3"));
            let Fence::Owned(record) = gate.inspect(Some(scope.clone())).await.unwrap() else {
                panic!("the original Post must remain fenced across a real process restart");
            };
            assert_eq!(record.operation_id().to_string(), operation);
            assert_eq!(record.draft_id(), Some(id));
            let local_before = workflow.read_local(scope.clone(), id).await.unwrap();
            let (server_id, version, _) = draft_baseline(&local_before);
            let RecoveryResult::Committed(resolved) = web5::resolve(&client, generation, &record).await else {
                panic!("Host did not positively resolve the original Post");
            };
            let (outcome, permit) = resolved.into_parts();
            assert_eq!(outcome.document_id(), server_id);
            assert!(gate.release(permit.clone()).await.is_err());
            let settled = workflow.recover_committed(&gate, &client, generation, &outcome, permit).await.unwrap();
            let Some(ReceiptServerBaseline::Posted { receipt_id, posted_at_utc }) = receipt(&settled.draft).baseline() else {
                panic!("the local linked Receipt should be Posted with the original timestamp");
            };
            assert_eq!(*receipt_id, server_id);
            assert_eq!(workflow.read_local(scope.clone(), id).await, Some(settled.clone()));
            let server = receipt::get(&client, generation, &scope, server_id).await.unwrap();
            assert_eq!(server.status, DocumentStatus::Posted);
            assert_eq!(server.posted_at_utc.unwrap().as_str(), posted_at_utc);
            assert_ne!(server.version.as_str(), version);
            // Repeating a stale click after the fence clears must be rejected
            // locally by the saved Posted revision, before it could dispatch.
            assert!(matches!(workflow.submit(&gate, &client, generation, &scope, local_before, ReceiptAction::Post).await, ReceiptResult::NotSent(None)));
            assert!(matches!(gate.inspect(Some(scope)).await.unwrap(), Fence::Clear));
            return;
        }

        let warehouse = seed("RD_LIVE_WAREHOUSE_ID");
        let employee = seed("RD_LIVE_EMPLOYEE_ID");
        let product = seed("RD_LIVE_PRODUCT_ID");
        let capabilities = receipt::capabilities(&client, generation, &scope).await.unwrap();
        assert!(capabilities.read && capabilities.write && capabilities.post);
        assert!(receipt::lookup_employees(&client, generation, &scope, None, 20).await.unwrap().iter().any(|entry| entry.id.get() == employee));
        let balances = InventoryBalancesQuery { page_number: 1, page_size: 10, warehouse_id: Some(warehouse), product_id: Some(product), search: None };
        let before = receipt::inventory_balances(&client, generation, &scope, balances).await.unwrap();
        let quantity_before = before.items.first().map_or(0, |stock| ten_thousandths(stock.quantity.as_str()));
        let value_before = before.items.first().map_or(0, |stock| ten_thousandths(stock.inventory_value.as_str()));

        let directory = tempfile::tempdir().unwrap();
        let gate = WriteGate::new(directory.path().join("pending.sqlite3"));
        let path = directory.path().join("workspace.sqlite3");
        let workflow = ReceiptWorkflow::new(path.clone());
        let mut store = DraftStore::open(&path).unwrap();
        let mut draft = Draft::receipt();
        let entry = edit(&mut draft);
        entry.receipt_date = "2026-12-01".into();
        entry.warehouse = Some(reference(warehouse));
        entry.employee = Some(reference(employee));
        entry.note = Some("Kiểm thử RD-05".into());
        entry.lines[0].product = Some(reference(product));
        entry.lines[0].quantity = "1.0".into();
        entry.lines[0].unit_cost = "9.5".into();
        let stable_line = entry.lines[0].id;
        let revision = store.save(&scope, &draft, 0).unwrap();
        let ReceiptResult::Saved(created) = workflow.submit(&gate, &client, generation, &scope, StoredDraft { draft, revision }, ReceiptAction::SaveServer).await else {
            panic!("server Create should return a durable Draft ACK");
        };
        let (server_id, old_version, old_server_line) = draft_baseline(&created);
        assert_eq!(receipt(&created.draft).lines[0].id, stable_line);

        let conflict_directory = tempfile::tempdir().unwrap();
        let conflict_path = conflict_directory.path().join("workspace.sqlite3");
        std::fs::copy(&path, &conflict_path).unwrap();

        let mut changed = created.draft.clone();
        let entry = edit(&mut changed);
        entry.lines[0].quantity = "2.5".into();
        entry.lines[0].unit_cost = "11.2500".into();
        let revision = store.save(&scope, &changed, created.revision).unwrap();
        let ReceiptResult::Saved(updated) = workflow.submit(&gate, &client, generation, &scope, StoredDraft { draft: changed, revision }, ReceiptAction::SaveServer).await else {
            panic!("server Update should return a new durable version and new server line ID");
        };
        let (updated_id, current_version, updated_server_line) = draft_baseline(&updated);
        assert_eq!(server_id, updated_id);
        assert_ne!(old_version, current_version);
        assert_ne!(old_server_line, updated_server_line);
        assert_eq!(receipt(&updated.draft).lines[0].id, stable_line);

        // Independent disposable client files model another workstation
        // holding the stale version. A dispatched 409 stays fenced there.
        let conflict_gate = WriteGate::new(conflict_directory.path().join("pending.sqlite3"));
        let conflict_flow = ReceiptWorkflow::new(conflict_path.clone());
        let mut stale = created.draft.clone();
        edit(&mut stale).note = Some("Nội dung cần giữ khi xung đột".into());
        let revision = DraftStore::open(&conflict_path).unwrap().save(&scope, &stale, created.revision).unwrap();
        let ReceiptResult::Uncertain { record: conflict_record, error: Some(error) } = conflict_flow.submit(&conflict_gate, &client, generation, &scope, StoredDraft { draft: stale.clone(), revision }, ReceiptAction::SaveServer).await else {
            panic!("stale version should return a trusted conflict and retain the original fence");
        };
        assert_eq!(error.delivery, Delivery::Response(409));
        assert_eq!(error.error, ClientError::Conflict);
        assert_eq!(error.host_code(), Some("GoodsReceipt.ConcurrencyConflict"));
        assert_eq!(conflict_flow.read_local(scope.clone(), stale.id).await.unwrap().draft, stale);
        assert!(matches!(conflict_gate.inspect(Some(scope.clone())).await.unwrap(), Fence::Owned(ref pending) if pending == conflict_record.as_ref()));
        let current = receipt::get(&client, generation, &scope, server_id).await.unwrap();
        assert_eq!(current.version.as_str(), current_version);
        assert_eq!(current.lines[0].receipt_line_id.get(), updated_server_line);
        assert_ne!(current.note, receipt(&stale).note);
        let (denied, denied_scope, denied_generation) = live::login(true).await;
        assert_eq!(receipt::get(&denied, denied_generation, &denied_scope, server_id).await.unwrap_err().delivery, Delivery::Response(403));

        let body: ReceiptPostRequest = serde_json::from_value(json!({ "expectedVersion": current_version })).unwrap();
        let (frozen, prepared) = FrozenReceiptMutation::new(scope.clone(), RecoveryProtocol::Web5, Some(updated.draft.id), ReceiptMutation::Post { id: server_id, body }).unwrap();
        let operation = prepared.record().operation_id();
        let calls = Cell::new(0);
        let lost = gate.execute(prepared, async |permit| {
            calls.set(calls.get() + 1);
            let ack = frozen.dispatch(permit, &client, generation).await.unwrap();
            assert!(matches!(ack, ReceiptMutationAck::Posted(ref post) if post.receipt_id.get() == server_id));
            // Discard the real ACK at the coordinator boundary after SQL commit.
            Attempt::<()>::Uncertain(None)
        }).await;
        assert!(matches!(lost, DispatchResult::Uncertain { .. }));
        assert!(matches!(workflow.submit(&gate, &client, generation, &scope, updated.clone(), ReceiptAction::Post).await, ReceiptResult::Fenced));
        assert_eq!(calls.get(), 1);
        drop(store);
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", CASE])
            .env("RD05_RESTART_DIRECTORY", directory.path())
            .env("RD05_RESTART_DRAFT", updated.draft.id.as_uuid().to_string())
            .env("RD05_RESTART_OPERATION", operation.to_string())
            .output().unwrap();
        assert!(child.status.success(), "restart case failed: {}\n{}", child.status, String::from_utf8_lossy(&child.stdout));
        assert!(matches!(gate.inspect(Some(scope.clone())).await.unwrap(), Fence::Clear));

        let after = receipt::inventory_balances(&client, generation, &scope, balances).await.unwrap();
        assert_eq!(after.items.len(), 1);
        let stock = &after.items[0];
        assert_eq!(ten_thousandths(stock.quantity.as_str()) - quantity_before, 25_000);
        assert_eq!(ten_thousandths(stock.inventory_value.as_str()) - value_before, 281_250);
        let collection = receipt::list(&client, generation, &scope, ReceiptListQuery {
            status: Some(DocumentStatus::Posted),
            warehouse_id: Some(warehouse),
            search: Some(&current.receipt_number),
            ..Default::default()
        }).await.unwrap();
        assert!(collection.items.iter().any(|row| row.receipt_id.get() == server_id));
        eprintln!("Receipt {server_id}, server lines {old_server_line} → {updated_server_line}, stale conflict {}, Post {operation}; second process confirmed Posted and stock deltas +2.5000, +28.1250.", conflict_record.operation_id());
    });
}
