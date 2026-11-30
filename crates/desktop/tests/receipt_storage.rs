use client_core::{
    drafts::{Draft, DraftBody, Scope},
    receipt::{ReceiptServerBaseline, ReceiptServerLine, ReceiptSubmission, ReceiptSubmissionLine},
    recovery::{OperationKind, PendingWrite, RecoveryProtocol},
};
use mydmsvn_desktop::storage::drafts::{DraftStore, Error};

#[test]
fn sales_schema_migration_keeps_the_version_two_receipt_settlement_history() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("workspace.sqlite3");
    let mut store = DraftStore::open(&path).unwrap();
    let draft = Draft::receipt();
    store.save(&scope(1), &draft, 0).unwrap();
    let create = PendingWrite::journaled(
        scope(1),
        RecoveryProtocol::Web5,
        OperationKind::ReceiptCreate,
        None,
        "a".repeat(64),
        Some(draft.id),
    )
    .unwrap();
    let settled = store
        .commit_receipt_outcome(create.record(), &baseline("AAAAAAAAAAE="))
        .unwrap();
    drop(store);
    let sqlite = rusqlite::Connection::open(&path).unwrap();
    sqlite
        .execute_batch(
            "DROP TABLE sales_settlements; DROP TABLE sales_dispatch; PRAGMA user_version = 2;",
        )
        .unwrap();
    drop(sqlite);

    let mut migrated = DraftStore::open(&path).unwrap();
    assert_eq!(
        migrated.get(&scope(1), draft.id).unwrap(),
        Some(settled.clone())
    );
    assert_eq!(
        migrated
            .commit_receipt_outcome(create.record(), &baseline("AAAAAAAAAAE="))
            .unwrap(),
        settled
    );
}

fn scope(actor: i32) -> Scope {
    Scope::from_verified_context(
        "https://example.test",
        "11111111-2222-4333-8444-555555555555",
        actor,
    )
    .unwrap()
}

fn baseline(version: &str) -> ReceiptServerBaseline {
    ReceiptServerBaseline::Draft {
        receipt_id: 42,
        version: version.to_owned(),
        submission: ReceiptSubmission {
            receipt_date: "2024-02-29".into(),
            warehouse_id: 1,
            employee_id: 2,
            note: None,
            lines: vec![ReceiptSubmissionLine {
                product_id: 3,
                quantity: "1.0000".into(),
                unit_cost: "2.0000".into(),
            }],
        },
        lines: vec![ReceiptServerLine {
            product_id: 3,
            receipt_line_id: 101,
        }],
    }
}

#[test]
fn stale_recovery_replay_does_not_regress_receipt_revision_or_editor() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("workspace.sqlite3");
    let mut store = DraftStore::open(&path).unwrap();
    let mut draft = Draft::receipt();
    let id = draft.id;
    let DraftBody::Receipt(receipt) = &mut draft.body else {
        unreachable!()
    };
    receipt.note = Some("local unsent edit".into());
    store.save(&scope(1), &draft, 0).unwrap();
    assert!(store.get(&scope(2), id).unwrap().is_none());
    let create = PendingWrite::journaled(
        scope(1),
        RecoveryProtocol::Web5,
        OperationKind::ReceiptCreate,
        None,
        "a".repeat(64),
        Some(id),
    )
    .unwrap();
    let update = PendingWrite::journaled(
        scope(1),
        RecoveryProtocol::Web5,
        OperationKind::ReceiptUpdate,
        Some(42),
        "b".repeat(64),
        Some(id),
    )
    .unwrap();
    assert_eq!(
        store
            .commit_receipt_outcome(create.record(), &baseline("AAAAAAAAAAE="))
            .unwrap()
            .revision,
        2
    );
    let newest = store
        .commit_receipt_outcome(update.record(), &baseline("AAAAAAAAAAI="))
        .unwrap();
    assert_eq!(newest.revision, 3);
    drop(store);
    let mut store = DraftStore::open(&path).unwrap();
    let replayed = store
        .commit_receipt_outcome(create.record(), &baseline("AAAAAAAAAAE="))
        .unwrap();
    assert_eq!(replayed, newest);
    let DraftBody::Receipt(receipt) = &replayed.draft.body else {
        unreachable!()
    };
    assert_eq!(receipt.note.as_deref(), Some("local unsent edit"));
    assert!(!receipt.is_synced());
    assert!(matches!(
        store.commit_receipt_outcome(create.record(), &baseline("AAAAAAAAAAI=")),
        Err(Error::InvalidSettlement)
    ));
}

#[test]
fn terminal_readback_checks_target_and_does_not_replace_draft_fields() {
    let directory = tempfile::tempdir().unwrap();
    let mut store = DraftStore::open(&directory.path().join("workspace.sqlite3")).unwrap();
    let draft = Draft::receipt();
    store.save(&scope(1), &draft, 0).unwrap();
    let create = PendingWrite::journaled(
        scope(1),
        RecoveryProtocol::Web5,
        OperationKind::ReceiptCreate,
        None,
        "a".repeat(64),
        Some(draft.id),
    )
    .unwrap();
    store
        .commit_receipt_outcome(create.record(), &baseline("AAAAAAAAAAE="))
        .unwrap();
    let post = PendingWrite::journaled(
        scope(1),
        RecoveryProtocol::Web5,
        OperationKind::ReceiptPost,
        Some(42),
        "b".repeat(64),
        Some(draft.id),
    )
    .unwrap();
    let wrong = ReceiptServerBaseline::Posted {
        receipt_id: 43,
        posted_at_utc: "2024-03-01T12:00:00Z".into(),
    };
    assert!(matches!(
        store.settle_receipt_not_executed(post.record(), Some(&wrong)),
        Err(Error::InvalidSettlement)
    ));
    let fresh = baseline("AAAAAAAAAAI=");
    let settled = store
        .settle_receipt_not_executed(post.record(), Some(&fresh))
        .unwrap();
    let DraftBody::Receipt(receipt) = settled.draft.body else {
        unreachable!()
    };
    assert_eq!(receipt.baseline(), Some(&fresh));
    assert_eq!(
        receipt.last_settled().unwrap().operation_id,
        post.record().operation_id()
    );
    assert!(!receipt.last_settled().unwrap().committed);
    let later_baseline = baseline("AAAAAAAAAAM=");
    let retried = store
        .settle_receipt_not_executed(post.record(), Some(&later_baseline))
        .unwrap();
    assert_eq!(retried.revision, 4);
    let DraftBody::Receipt(receipt) = retried.draft.body else {
        unreachable!()
    };
    assert_eq!(receipt.baseline(), Some(&later_baseline));

    let update = PendingWrite::journaled(
        scope(1),
        RecoveryProtocol::Web5,
        OperationKind::ReceiptUpdate,
        Some(42),
        "c".repeat(64),
        Some(draft.id),
    )
    .unwrap();
    store
        .commit_receipt_outcome(update.record(), &baseline("AAAAAAAAAAQ="))
        .unwrap();
    assert!(matches!(
        store.settle_receipt_not_executed(post.record(), Some(&baseline("AAAAAAAAAAY="))),
        Err(Error::InvalidSettlement)
    ));
    let new_post = PendingWrite::journaled(
        scope(1),
        RecoveryProtocol::Web5,
        OperationKind::ReceiptPost,
        Some(42),
        "d".repeat(64),
        Some(draft.id),
    )
    .unwrap();
    let posted = ReceiptServerBaseline::Posted {
        receipt_id: 42,
        posted_at_utc: "2024-03-01T12:00:00Z".into(),
    };
    let settled = store
        .commit_receipt_outcome(new_post.record(), &posted)
        .unwrap();
    let DraftBody::Receipt(receipt) = settled.draft.body else {
        unreachable!()
    };
    assert_eq!(receipt.baseline(), Some(&posted));
}

#[test]
fn guarded_delete_and_submission_require_the_current_owner_and_exact_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let mut store = DraftStore::open(&directory.path().join("workspace.sqlite3")).unwrap();
    let mut draft = Draft::receipt();
    store.save(&scope(1), &draft, 0).unwrap();
    let captured = store.get(&scope(1), draft.id).unwrap().unwrap();
    assert!(store.verify_submission(&scope(1), &captured).unwrap());
    assert!(!store.verify_submission(&scope(2), &captured).unwrap());
    assert!(matches!(
        store.delete_checked(&scope(1), draft.id, 1, || false),
        Err(Error::DeletionFenced)
    ));
    let DraftBody::Receipt(receipt) = &mut draft.body else {
        unreachable!()
    };
    receipt.note = Some("new edit".into());
    store.save(&scope(1), &draft, 1).unwrap();
    assert!(!store.verify_submission(&scope(1), &captured).unwrap());
    store
        .delete_checked(&scope(1), draft.id, 2, || true)
        .unwrap();
    assert!(store.get(&scope(1), draft.id).unwrap().is_none());
}

#[test]
fn migration_preserves_legacy_sample_rows_and_allows_typed_resave() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("workspace.sqlite3");
    let mut draft = Draft::receipt_sample();
    let DraftBody::ReceiptSample(lines) = &mut draft.body else {
        unreachable!()
    };
    lines[0].cells = ["Cà phê".to_owned(), "1.25".to_owned()];
    DraftStore::open(&path)
        .unwrap()
        .save(&scope(1), &draft, 0)
        .unwrap();
    let sqlite = rusqlite::Connection::open(&path).unwrap();
    sqlite
        .execute_batch("DROP TABLE receipt_settlements; DROP TABLE sales_settlements; DROP TABLE sales_dispatch; PRAGMA user_version = 1;")
        .unwrap();
    drop(sqlite);

    let mut store = DraftStore::open(&path).unwrap();
    let restored = store.get(&scope(1), draft.id).unwrap().unwrap();
    assert_eq!(restored.draft, draft);
    let DraftBody::ReceiptSample(lines) = &draft.body else {
        unreachable!()
    };
    let typed = client_core::receipt::ReceiptDraft::from_sample(lines).unwrap();
    draft.body = DraftBody::Receipt(Box::new(typed));
    assert_eq!(store.save(&scope(1), &draft, restored.revision).unwrap(), 2);
    assert_eq!(
        store.get(&scope(1), draft.id).unwrap().unwrap().draft,
        draft
    );
}
