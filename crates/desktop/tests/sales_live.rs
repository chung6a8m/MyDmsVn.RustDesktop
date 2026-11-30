#[path = "support/live.rs"]
mod live;

use std::{cell::Cell, path::PathBuf, process::Command};

use api_client::{
    auth::{Action, ClientError},
    dto::{
        DocumentStatus, ReceiptCreateRequest, ReceiptPostRequest, SalesCreateRequest,
        SalesPostRequest,
    },
    receipt::{self, FrozenReceiptMutation, InventoryBalancesQuery, ReceiptMutation},
    sales::{self, FrozenSalesMutation, SalesListQuery, SalesMutation, SalesMutationAck},
    transport::Delivery,
    web4::{OriginalOutcome, RecoveryResult, UnknownReason},
    web5,
};
use client_core::{
    drafts::{Draft, DraftBody, DraftId, StoredDraft},
    recovery::{Fence, OperationKind, RecoveryProtocol},
    sales::{SalesDraft, SalesReference, SalesServerBaseline},
};
use mydmsvn_desktop::{
    recovery::{Attempt, DispatchResult, WriteGate},
    sales_workflow::{SalesAction, SalesResult, SalesTerminalConfirmation, SalesWorkflow},
    storage::drafts::DraftStore,
};
use serde_json::json;

const CASE: &str = "live_sales_keeps_line_identity_and_recovers_post_after_actor_switch";

fn id(key: &str) -> i32 {
    std::env::var(key).unwrap().parse().unwrap()
}

fn reference(id: i32) -> SalesReference {
    SalesReference {
        id,
        label: format!("Fixture {id}"),
    }
}

fn sale(draft: &Draft) -> &SalesDraft {
    let DraftBody::Sales(sale) = &draft.body else {
        panic!("expected Sales draft")
    };
    sale
}

fn edit(draft: &mut Draft) -> &mut SalesDraft {
    let DraftBody::Sales(sale) = &mut draft.body else {
        panic!("expected Sales draft")
    };
    sale
}

fn sale_version(stored: &StoredDraft) -> (i64, &str) {
    match sale(&stored.draft).baseline() {
        Some(SalesServerBaseline::Draft {
            sale_id, version, ..
        }) => (*sale_id, version),
        _ => panic!("expected acknowledged Sales draft"),
    }
}

fn fixed(amount: &str, scale: usize) -> i128 {
    let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
    assert!(fraction.len() <= scale);
    whole.parse::<i128>().unwrap() * 10_i128.pow(scale as u32)
        + format!("{fraction:0<scale$}").parse::<i128>().unwrap()
}

#[test]
#[ignore = "requires the isolated loopback Host and separate fixture SQL operator"]
fn live_web5_sales_not_observed_requires_certification_review_and_a_new_action() {
    live::require_isolated_mutations();
    assert_eq!(
        std::env::var("RD_LIVE_ALLOW_OPERATOR").as_deref(),
        Ok("isolated-sales-no-dispatch-only")
    );
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (client, scope, generation) = live::login(false).await;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.sqlite3");
        let workflow = SalesWorkflow::new(path.clone());
        let gate = WriteGate::new(directory.path().join("pending.sqlite3"));
        let mut store = DraftStore::open(&path).unwrap();
        let mut draft = Draft::sales();
        let draft_id = draft.id;
        let warehouse = id("RD_LIVE_WAREHOUSE_ID");
        let customer = id("RD_LIVE_CUSTOMER_ID");
        let employee = id("RD_LIVE_EMPLOYEE_ID");
        let product = id("RD_LIVE_PRODUCT_ID");
        let entry = edit(&mut draft);
        entry.sale_date = "2026-12-01".into();
        entry.warehouse = Some(reference(warehouse));
        entry.customer = Some(reference(customer));
        entry.employee = Some(reference(employee));
        entry.note = Some("RD06 controlled no-dispatch".into());
        entry.lines[0].product = Some(reference(product));
        entry.lines[0].qty = "1".into();
        entry.lines[0].unit_price = "9".into();
        let revision = store.save(&scope,&draft,0).unwrap();
        let saved = StoredDraft { draft, revision };
        let input: SalesCreateRequest = serde_json::from_value(json!({
            "saleDate":"2026-12-01","warehouseId":warehouse,"employeeId":employee,
            "customerId":customer,"note":"RD06 controlled no-dispatch","lines":[
                {"saleLineId":"0","productId":product,"qty":"1","unitPrice":"9","isGift":false}
            ]
        })).unwrap();
        let (send, prepared) = FrozenSalesMutation::new(scope.clone(),RecoveryProtocol::Web5,Some(draft_id),SalesMutation::Create(input)).unwrap();
        let DispatchResult::Uncertain { record, .. } = gate.execute(prepared,async |permit| {
            assert!(store.capture_sales_dispatch(permit.record(),&saved).unwrap());
            drop(send);
            // This adapter has no path that emits the prepared POST. The
            // independent SQL operator step also verifies journal absence.
            Attempt::<()>::Uncertain(None)
        }).await else { panic!("must retain the controlled non-dispatched intent in UNKNOWN"); };
        assert!(matches!(web5::resolve(&client,generation,&record).await,RecoveryResult::Unknown(UnknownReason::NotObserved)));
        assert!(matches!(workflow.submit(&gate,&client,generation,&scope,saved.clone(),SalesAction::SaveServer).await,SalesResult::Fenced));

        let identity = json!({
            "Epoch":scope.deployment_epoch(),"Actor":scope.actor(),
            "Operation":record.operation_id(),"Hash":record.fingerprint()
        });
        let operator = Command::new("pwsh")
            .args(["-NoProfile","-File","target/rd-live/fixture.ps1","CertifySalesNoDispatch","-Identity",&identity.to_string()])
            .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .output().unwrap();
        assert!(
            operator.status.success(),
            "fixture operator failed: {}\n{}",
            operator.status,
            String::from_utf8_lossy(&operator.stderr)
        );
        let RecoveryResult::NotExecuted(certified) = web5::resolve(&client,generation,&record).await else {
            panic!("the original scope should see the exact operator certificate");
        };
        assert_eq!(certified.record(),record.as_ref());
        assert!(certified.certificate().case_id().starts_with("RD06-NoDispatch-"));
        let displayed = SalesWorkflow::review_baseline(&client,generation,&record).await.unwrap();
        assert!(matches!(gate.inspect(Some(scope.clone())).await.unwrap(),Fence::Owned(_)));
        // A prior display does not release a newer server view.
        assert!(matches!(workflow.confirm_not_executed(&gate,&client,generation,&certified,&json!({})).await,
            SalesTerminalConfirmation::ReviewAgain(_, _)));
        assert!(matches!(gate.inspect(Some(scope.clone())).await.unwrap(),Fence::Owned(_)));
        let SalesTerminalConfirmation::Settled(settled) =
            workflow.confirm_not_executed(&gate,&client,generation,&certified,&displayed).await else {
                panic!("explicit review confirmation must update SQLite and release");
            };
        assert_eq!(sale(&settled.draft).note,sale(&saved.draft).note);
        assert!(sale(&settled.draft).baseline().is_none());
        assert!(matches!(gate.inspect(Some(scope.clone())).await.unwrap(),Fence::Clear));
        assert!(matches!(web5::resolve(&client,generation,&record).await,RecoveryResult::NotExecuted(_)));
        let SalesResult::Saved(created) = workflow.submit(&gate,&client,generation,&scope,settled,SalesAction::SaveServer).await else {
            panic!("only this separate confirmed call may create a Sale");
        };
        let new_id = sale(&created.draft).last_settled().unwrap().operation_id;
        assert_ne!(new_id,record.operation_id());
        eprintln!("404 NotObserved retained Sale Create {}; certified it without dispatch, explicit confirmation released, separate Create {}.",record.operation_id(),new_id);
    });
}

#[test]
#[ignore = "requires isolated loopback Host/SQL; run with a freshly provisioned fixture"]
fn live_sales_keeps_line_identity_and_recovers_post_after_actor_switch() {
    live::require_isolated_mutations();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (client, scope, generation) = live::login(false).await;
        if let Some(directory) = std::env::var_os("RD06_RESTART_DIRECTORY") {
            let directory = PathBuf::from(directory);
            let gate = WriteGate::new(directory.join("pending.sqlite3"));
            let workflow = SalesWorkflow::new(directory.join("workspace.sqlite3"));
            let Fence::Owned(record) = gate.inspect(Some(scope.clone())).await.unwrap() else {
                panic!("original Sales operation must survive restart");
            };
            assert_eq!(record.journal_kind(), Some(OperationKind::SalesPost));
            assert_eq!(record.operation_id().to_string(), std::env::var("RD06_RESTART_OPERATION").unwrap());
            let draft_id = DraftId::parse(&std::env::var("RD06_RESTART_DRAFT").unwrap()).unwrap();
            let before = workflow.read_local(scope.clone(), draft_id).await.unwrap();
            let (sale_id, version_before) = sale_version(&before);
            let RecoveryResult::Committed(found) = web5::resolve(&client, generation, &record).await else {
                panic!("WEB5 must resolve the original Post");
            };
            let (outcome, permit) = found.into_parts();
            let OriginalOutcome::SalesPosted(original) = outcome.data() else {
                panic!("Receipt and Sales journal results must remain distinct");
            };
            assert_ne!(original.version.as_str(), version_before);
            assert!(gate.release(permit.clone()).await.is_err());
            let recovered = workflow.recover_committed(&gate,&client,generation,&outcome,permit).await.unwrap();
            let Some(SalesServerBaseline::Posted { sale_id: recovered_id, version, posted_at_utc, detail: Some(amounts) }) = sale(&recovered.draft).baseline() else {
                panic!("verified Sales state must preserve original Post identity and exact authorized totals");
            };
            assert_eq!(*recovered_id, sale_id);
            assert_eq!(version, original.version.as_str());
            assert_eq!(posted_at_utc, original.posted_at_utc.as_str());
            assert_eq!(fixed(&amounts.total_amount,4), 221_250);
            assert_eq!(fixed(&amounts.total_cost,4), 140_625);
            assert_eq!(fixed(&amounts.gross_profit,4), 80_625);
            assert_eq!(amounts.lines.len(), 3);
            for line in &amounts.lines {
                assert_eq!(fixed(line.posted_unit_cost.as_deref().unwrap(), 8), 312_500_000);
            }
            assert_eq!(workflow.read_local(scope.clone(),draft_id).await, Some(recovered));
            assert!(matches!(workflow.submit(&gate,&client,generation,&scope,before,SalesAction::Post).await,SalesResult::NotSent(None)));
            assert!(matches!(gate.inspect(Some(scope)).await.unwrap(),Fence::Clear));
            return;
        }

        let warehouse = id("RD_LIVE_WAREHOUSE_ID");
        let customer = id("RD_LIVE_CUSTOMER_ID");
        let employee = id("RD_LIVE_EMPLOYEE_ID");
        let product = id("RD_LIVE_PRODUCT_ID");
        let directory = tempfile::tempdir().unwrap();
        let gate = WriteGate::new(directory.path().join("pending.sqlite3"));
        let path = directory.path().join("workspace.sqlite3");
        let workflow = SalesWorkflow::new(path.clone());
        let mut store = DraftStore::open(&path).unwrap();

        // Stock is seeded through the real Receipt workflow, not table writes.
        let input: ReceiptCreateRequest = serde_json::from_value(json!({
            "receiptDate": "2026-12-01", "warehouseId": warehouse, "employeeId": employee,
            "note": "RD-06 stock fixture", "lines": [{"productId":product,"quantity":"20","unitCost":"3.125"}]
        })).unwrap();
        let (seed, intent) = FrozenReceiptMutation::new(
            scope.clone(), RecoveryProtocol::Web5, None, ReceiptMutation::Create(input),
        ).unwrap();
        let DispatchResult::Acknowledged(receipt::ReceiptMutationAck::Draft(stock_receipt)) =
            gate.execute(intent,async |permit| seed.dispatch(permit,&client,generation).await.into()).await else {
                panic!("fixture Receipt create failed");
            };
        let receipt_id = stock_receipt.receipt_id.get();
        let (seed, intent) = FrozenReceiptMutation::new(scope.clone(),RecoveryProtocol::Web5,None,
            ReceiptMutation::Post {id: receipt_id,body: ReceiptPostRequest {expected_version:stock_receipt.version}}).unwrap();
        assert!(matches!(gate.execute(intent,async |permit| seed.dispatch(permit,&client,generation).await.into()).await,
            DispatchResult::Acknowledged(receipt::ReceiptMutationAck::Posted(_))));
        let balances = InventoryBalancesQuery {warehouse_id:Some(warehouse),product_id:Some(product),..Default::default()};
        let stock_before = receipt::inventory_balances(&client,generation,&scope,balances).await.unwrap();

        let mut draft = Draft::sales();
        let draft_id = draft.id;
        let entry = edit(&mut draft);
        entry.sale_date = "2026-12-01".into();
        entry.customer = Some(reference(customer));
        entry.warehouse = Some(reference(warehouse));
        entry.employee = Some(reference(employee));
        entry.note = Some("Dòng trùng và hàng tặng".into());
        let sold = entry.lines[0].id;
        entry.lines[0].product = Some(reference(product));
        entry.lines[0].qty = "2".into();
        entry.lines[0].unit_price = "7.25".into();
        let gift = entry.add_line().unwrap();
        entry.lines[1].product = Some(reference(product));
        entry.lines[1].qty = "1".into();
        entry.lines[1].unit_price = "9".into();
        entry.lines[1].is_gift = true;
        let revision = store.save(&scope,&draft,0).unwrap();
        let SalesResult::Saved(created) = workflow.submit(&gate,&client,generation,&scope,StoredDraft{draft,revision},SalesAction::SaveServer).await else {
            panic!("Sales Create must acknowledge with bound line IDs");
        };
        assert!(sale(&created.draft).is_synced());
        let (sale_id, first_version) = sale_version(&created);
        let receipt_same_id = receipt::get(&client,generation,&scope,sale_id).await.unwrap();
        assert_eq!(receipt_same_id.note.as_deref(), Some("RD-06 stock fixture"));
        let old_sold = sale(&created.draft).server_line_id(sold).unwrap();
        let old_gift = sale(&created.draft).server_line_id(gift).unwrap();
        assert_ne!(old_sold, old_gift);
        let conflicting_client = tempfile::tempdir().unwrap();
        let conflict_path = conflicting_client.path().join("workspace.sqlite3");
        std::fs::copy(&path,&conflict_path).unwrap();

        let mut changed = created.draft.clone();
        let entry = edit(&mut changed);
        assert!(entry.move_line(gift,0));
        entry.lines[1].qty = "2.5".into();
        let extra = entry.add_line().unwrap();
        entry.lines[2].product = Some(reference(product));
        entry.lines[2].qty = "1".into();
        entry.lines[2].unit_price = "4".into();
        let revision = store.save(&scope,&changed,created.revision).unwrap();
        let SalesResult::Saved(updated) = workflow.submit(&gate,&client,generation,&scope,StoredDraft {draft:changed,revision},SalesAction::SaveServer).await else {
            panic!("Sales Update must acknowledge a new version without replacing existing line IDs");
        };
        let (_, version) = sale_version(&updated);
        assert_ne!(version, first_version);
        let saved = sale(&updated.draft);
        assert!(saved.is_synced());
        assert_eq!(saved.server_line_id(sold),Some(old_sold));
        assert_eq!(saved.server_line_id(gift),Some(old_gift));
        let added = saved.server_line_id(extra).unwrap();
        assert!(![old_sold,old_gift].contains(&added));
        let on_server = sales::get(&client,generation,&scope,sale_id).await.unwrap();
        assert_eq!(on_server.lines.iter().map(|line| line.sale_line_id.get()).collect::<Vec<_>>(),[old_gift,old_sold,added]);
        assert!(on_server.lines[0].is_gift);
        assert_eq!(fixed(on_server.lines[0].line_amount.as_str(),4),0);

        let conflict_gate = WriteGate::new(conflicting_client.path().join("pending.sqlite3"));
        let conflict_workflow = SalesWorkflow::new(conflict_path.clone());
        let mut stale = created.draft.clone();
        edit(&mut stale).note = Some("Giữ nội dung khi xung đột phiên bản".into());
        let revision = DraftStore::open(&conflict_path).unwrap().save(&scope,&stale,created.revision).unwrap();
        let SalesResult::Uncertain { record: conflict, error: Some(error) } = conflict_workflow.submit(
            &conflict_gate,&client,generation,&scope,StoredDraft {draft:stale.clone(),revision},SalesAction::SaveServer
        ).await else { panic!("Sales version conflict must keep its isolated client fenced"); };
        assert_eq!(error.delivery,Delivery::Response(409));
        assert_eq!(error.error,ClientError::Conflict);
        assert_eq!(error.host_code(),Some("SalesReceipt.ConcurrencyConflict"));
        assert_eq!(conflict_workflow.read_local(scope.clone(),draft_id).await.unwrap().draft,stale);
        assert_eq!(sales::get(&client,generation,&scope,sale_id).await.unwrap().version.as_str(),version);

        let (frozen, prepared) = FrozenSalesMutation::new(scope.clone(),RecoveryProtocol::Web5,Some(draft_id),
            SalesMutation::Post {id:sale_id,body:SalesPostRequest {expected_version:version.to_owned().try_into().unwrap()}}).unwrap();
        let operation = prepared.record().operation_id();
        let observed = Cell::new(0);
        let lost = gate.execute(prepared,async |permit| {
            assert!(store.capture_sales_dispatch(permit.record(),&updated).unwrap());
            observed.set(observed.get()+1);
            assert!(matches!(frozen.dispatch(permit,&client,generation).await.unwrap(),SalesMutationAck::Posted(post) if post.sale_id.get() == sale_id && post.version.as_str() != version));
            Attempt::<()>::Uncertain(None)
        }).await;
        let DispatchResult::Uncertain { record, .. } = lost else { panic!("must retain pending after ACK drop"); };
        assert_eq!(observed.get(),1);
        assert!(matches!(workflow.submit(&gate,&client,generation,&scope,updated,SalesAction::Post).await, SalesResult::Fenced));

        client.start(Action::Logout).unwrap().run().await.unwrap();
        let (other, other_scope, other_generation) = live::login(true).await;
        assert!(matches!(gate.inspect(Some(other_scope.clone())).await.unwrap(),Fence::OtherOwner));
        assert!(workflow.read_local(other_scope,draft_id).await.is_none());
        assert!(matches!(web5::resolve(&other,other_generation,&record).await,RecoveryResult::Unknown(_)));
        drop(store);
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored","--exact",CASE])
            .env("RD06_RESTART_DIRECTORY",directory.path())
            .env("RD06_RESTART_DRAFT",draft_id.as_uuid().to_string())
            .env("RD06_RESTART_OPERATION",operation.to_string())
            .output().unwrap();
        assert!(child.status.success(),"second process failed: {}\n{}", child.status, String::from_utf8_lossy(&child.stdout));
        let (client, scope, generation) = live::login(false).await;
        assert!(matches!(gate.inspect(Some(scope.clone())).await.unwrap(),Fence::Clear));
        let result = sales::list(&client,generation,&scope,SalesListQuery {warehouse_id:Some(warehouse), status:Some(DocumentStatus::Posted),..Default::default()}).await.unwrap();
        assert!(result.items.iter().any(|item|item.sale_id.get()==sale_id));
        let stock_after = receipt::inventory_balances(&client,generation,&scope,balances).await.unwrap();
        assert_eq!(fixed(stock_before.items[0].quantity.as_str(),4)-fixed(stock_after.items[0].quantity.as_str(),4),45_000);
        assert_eq!(fixed(stock_before.items[0].inventory_value.as_str(),4)-fixed(stock_after.items[0].inventory_value.as_str(),4),140_625);
        assert_eq!(receipt::get(&client,generation,&scope,sale_id).await.unwrap().version,receipt_same_id.version);
        eprintln!("Sales {sale_id} and Receipt {sale_id} isolated; existing line IDs {old_gift}, {old_sold}, new {added}; conflict {}; recovered Post {operation}; total 22.1250, cost 14.0625, profit 8.0625.",conflict.operation_id());
    });
}
