use std::{cell::Cell, path::Path};

use client_core::{
    drafts::Scope,
    recovery::{Fence, OperationKind, PendingWrite, PreparedWrite, RecoveryProtocol},
};
use mydmsvn_desktop::recovery::{Attempt, DispatchResult, WriteGate};

fn scope(actor: i32) -> Scope {
    Scope::from_verified_context(
        "https://contract.invalid",
        "11111111-2222-4333-8444-555555555555",
        actor,
    )
    .unwrap()
}

fn prepare(scope: Scope) -> PreparedWrite {
    PendingWrite::journaled(
        scope,
        RecoveryProtocol::Web5,
        OperationKind::ReceiptCreate,
        None,
        "a".repeat(64),
        None,
    )
    .unwrap()
}

fn gate(directory: &Path) -> WriteGate {
    WriteGate::new(directory.join("pending.sqlite3"))
}

#[test]
fn an_unacknowledged_write_fences_all_writes_after_restart() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let original = gate(directory.path());
        let dispatches = Cell::new(0);
        let intent = prepare(scope(1));
        let operation = intent.record().operation_id();
        let result = original
            .execute(intent, async |_| {
                dispatches.set(dispatches.get() + 1);
                Attempt::<()>::Uncertain(None)
            })
            .await;
        assert!(matches!(result, DispatchResult::Uncertain { .. }));

        let restarted = gate(directory.path());
        assert!(matches!(
            restarted.inspect(Some(scope(1))).await.unwrap(),
            Fence::Owned(record) if record.operation_id() == operation
        ));
        assert!(matches!(
            restarted.inspect(Some(scope(2))).await.unwrap(),
            Fence::OtherOwner
        ));
        let blocked = restarted
            .execute(prepare(scope(2)), async |_| {
                dispatches.set(dispatches.get() + 1);
                Attempt::Acknowledged(())
            })
            .await;
        assert!(matches!(blocked, DispatchResult::Fenced));
        assert_eq!(dispatches.get(), 1);
    });
}

#[test]
fn only_a_known_before_dispatch_failure_or_a_validated_acknowledgement_releases() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let gate = gate(directory.path());
        assert!(matches!(
            gate.execute(prepare(scope(1)), async |_| Attempt::<()>::NotSent(None))
                .await,
            DispatchResult::NotSent(None)
        ));
        assert!(matches!(
            gate.inspect(Some(scope(1))).await.unwrap(),
            Fence::Clear
        ));
        assert!(matches!(
            gate.execute(prepare(scope(1)), async |_| Attempt::Acknowledged(42))
                .await,
            DispatchResult::Acknowledged(42)
        ));
        assert!(matches!(
            gate.inspect(Some(scope(1))).await.unwrap(),
            Fence::Clear
        ));
    });
}

#[test]
fn local_persistence_failure_prevents_the_http_attempt() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let directory = tempfile::tempdir().unwrap();
        // SQLite cannot open a directory as its file.
        let gate = WriteGate::new(directory.path().to_owned());
        let result = gate
            .execute(prepare(scope(1)), async |_| {
                panic!("dispatch must not run when reservation fails");
                #[allow(unreachable_code)]
                Attempt::Acknowledged(())
            })
            .await;
        assert!(matches!(result, DispatchResult::Unavailable));
    });
}

#[test]
fn linked_draft_holds_the_fence_until_outcome_can_be_saved_locally() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let gate = gate(directory.path());
        let owner = scope(1);
        let prepared = PendingWrite::journaled(
            owner.clone(),
            RecoveryProtocol::Web5,
            OperationKind::ReceiptCreate,
            None,
            "a".repeat(64),
            Some(client_core::drafts::Draft::receipt_sample().id),
        )
        .unwrap();
        assert!(matches!(
            gate.execute(prepared, async |_| Attempt::Acknowledged(42))
                .await,
            DispatchResult::Uncertain { .. }
        ));
        assert!(matches!(
            gate.inspect(Some(owner)).await.unwrap(),
            Fence::Owned(_)
        ));
    });
}

#[test]
fn recovery_panel_only_shows_operation_identity_to_its_verified_owner() {
    use std::time::{Duration, Instant};

    use egui_kittest::{Harness, kittest::Queryable};
    use mydmsvn_desktop::{
        app::configure_fonts,
        shell::{Shell, render},
        storage::Worker,
    };

    fn wait_for(harness: &mut Harness<'_, Shell>, label: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            // The recovery spinner can keep requesting frames until SQLite replies.
            harness.step();
            if harness.query_by_label(label).is_some() {
                return;
            }
            assert!(Instant::now() < deadline, "missing label {label}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let gate = gate(directory.path());
    let worker = Worker::start(directory.path().to_owned(), || {}).unwrap();
    let runtime = worker.runtime_handle();
    let prepared = prepare(scope(1));
    let label = format!("UNKNOWN · {}", prepared.record().operation_id());
    runtime.block_on(gate.execute(prepared, async |_| Attempt::<()>::Uncertain(None)));

    let mut shell =
        Shell::with_runner(worker).with_recovery(gate, runtime, egui::Context::default());
    shell.set_authenticated_scope(Some(scope(1)));
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .build_ui_state(render, shell);
    harness.get_by_label("Đối soát thao tác ghi").click();
    wait_for(&mut harness, &label);

    harness.state_mut().set_authenticated_scope(Some(scope(2)));
    harness.step();
    assert!(harness.query_by_label(&label).is_none());
    wait_for(
        &mut harness,
        "Có thao tác đang chờ. Đăng nhập đúng tài khoản và máy chủ để kiểm tra.",
    );
    assert!(harness.query_by_label(&label).is_none());
}

async fn live_session() -> (api_client::auth::SessionClient, Scope, u64) {
    use api_client::auth::{Action, OperationProfile, SessionClient};

    let origin = std::env::var("RD_LIVE_ORIGIN").expect("use the isolated fixture launcher");
    let parsed = url::Url::parse(&origin).unwrap();
    assert_eq!(parsed.host_str(), Some("localhost"));
    let client = SessionClient::new(&origin, OperationProfile::Web5).unwrap();
    let view = client
        .start(Action::Login {
            username: std::env::var("RD_LIVE_USERNAME").unwrap(),
            password: std::env::var("RD_LIVE_PASSWORD").unwrap(),
        })
        .unwrap()
        .run()
        .await
        .unwrap();
    (client, view.scope.unwrap(), view.generation)
}

#[test]
#[ignore = "requires the isolated loopback RD live Host/SQL fixture"]
fn live_sql_committed_lost_ack_survives_client_process_restart() {
    use api_client::{
        web4::{FrozenMutation, RecoveryResult},
        web5,
    };

    assert_eq!(
        std::env::var("RD_LIVE_ALLOW_MUTATION").as_deref(),
        Ok("isolated-rust-desktop-only")
    );
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (client, scope, generation) = live_session().await;

        if let Some(path) = std::env::var_os("RD02B_RESTART_DB") {
            let gate = WriteGate::new(path.into());
            let Fence::Owned(record) = gate.inspect(Some(scope.clone())).await.unwrap() else {
                panic!("the restarted client must find the original operation");
            };
            assert_eq!(
                record.operation_id().to_string(),
                std::env::var("RD02B_EXPECTED_OPERATION").unwrap()
            );
            let RecoveryResult::Committed(committed) = web5::resolve(&client, generation, &record).await else {
                panic!("Host did not positively resolve the original operation");
            };
            let (outcome, permit) = committed.into_parts();
            assert_eq!(
                outcome.document_id().to_string(),
                std::env::var("RD02B_EXPECTED_DOCUMENT").unwrap()
            );
            assert!(matches!(
                gate.release(permit).await.unwrap(),
                mydmsvn_desktop::storage::pending::ReleaseResult::Released
            ));
            assert!(matches!(gate.inspect(Some(scope)).await.unwrap(), Fence::Clear));
            return;
        }

        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("pending.sqlite3");
        let gate = WriteGate::new(db.clone());
        let id = |key| std::env::var(key).unwrap().parse::<i32>().unwrap();
        let body = serde_json::json!({
            "receiptDate": "2026-12-01",
            "warehouseId": id("RD_LIVE_WAREHOUSE_ID"),
            "employeeId": id("RD_LIVE_EMPLOYEE_ID"),
            "note": "RD-02B controlled ACK loss",
            "lines": [{
                "productId": id("RD_LIVE_PRODUCT_ID"),
                "quantity": "1.0000",
                "unitCost": "12.5000"
            }]
        });
        let (mutation, prepared) = FrozenMutation::new(
            scope.clone(),
            RecoveryProtocol::Web5,
            OperationKind::ReceiptCreate,
            None,
            None,
            &body.to_string(),
        )
        .unwrap();
        let operation_id = prepared.record().operation_id();
        let observer = Cell::new(None);
        let dispatches = Cell::new(0);
        let unknown = gate
            .execute(prepared, async |permit| {
                dispatches.set(dispatches.get() + 1);
                let actual_ack = mutation.dispatch(permit, &client, generation).await.unwrap();
                observer.set(Some(actual_ack.document_id()));
                // The fault adapter drops the real Host ACK before the client
                // operation coordinator gets it.
                Attempt::<()>::Uncertain(None)
            })
            .await;
        assert_eq!(dispatches.get(), 1);
        assert!(matches!(unknown, DispatchResult::Uncertain { .. }));
        let document = observer.get().expect("Host committed a real receipt");
        let restart = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "live_sql_committed_lost_ack_survives_client_process_restart",
            ])
            .env("RD02B_RESTART_DB", db)
            .env("RD02B_EXPECTED_OPERATION", operation_id.to_string())
            .env("RD02B_EXPECTED_DOCUMENT", document.to_string())
            .output()
            .unwrap();
        assert!(restart.status.success(), "reconciliation child did not pass: {}", restart.status);
        assert!(matches!(gate.inspect(Some(scope)).await.unwrap(), Fence::Clear));
        eprintln!("Verified one dispatch; recovered {operation_id} as receipt {document} in a second process.");
    });
}
