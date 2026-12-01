use client_core::{
    drafts::Scope,
    recovery::{
        AuthorizedBaseline, Catalog, DispatchPermit, JournalIdentity, OperationKind, PendingWrite,
        ReadbackKind, RecoveryProtocol, StoredPending, TerminalCertificate,
    },
};

const EPOCH: &str = "11111111-2222-4333-8444-555555555555";
const FINGERPRINT: &str = "506d037bfd166b73e39b65939204d9830714934c3b98d1d78911b5ec3a8e1292";
const TARGET: i64 = 9_007_199_254_740_993;

fn scope(actor: i32) -> Scope {
    Scope::from_verified_context("https://example.test", EPOCH, actor).unwrap()
}

fn journal(protocol: RecoveryProtocol) -> client_core::recovery::PreparedWrite {
    PendingWrite::journaled(
        scope(42),
        protocol,
        OperationKind::ReceiptUpdate,
        Some(TARGET),
        FINGERPRINT.into(),
        None,
    )
    .unwrap()
}

fn identity(pending: &PendingWrite) -> JournalIdentity<'_> {
    JournalIdentity {
        scope: pending.scope(),
        protocol: pending.protocol(),
        operation_id: pending.operation_id(),
        kind: pending.journal_kind().unwrap(),
        method: pending.method(),
        route_scope: pending.route_scope(),
        target_id: pending.target_id(),
        fingerprint: pending.fingerprint(),
    }
}

#[test]
fn journal_record_keeps_the_registered_identity_and_requires_well_formed_target_and_digest() {
    let pending = journal(RecoveryProtocol::Web4);
    let pending = pending.record();
    assert_eq!(pending.operation_id().get_version_num(), 4);
    assert_eq!(pending.method(), "PUT");
    assert_eq!(
        pending.route_scope(),
        "/api/v1/goods-receipts/{receiptId}/draft"
    );
    assert_eq!(pending.target_id(), Some(TARGET));
    assert_eq!(pending.fingerprint(), FINGERPRINT);
    assert_eq!(pending.journal_kind().unwrap().as_str(), "Receipt.Update");
    for (kind, target, fingerprint, protocol) in [
        (
            OperationKind::ReceiptUpdate,
            None,
            FINGERPRINT.to_owned(),
            RecoveryProtocol::Web5,
        ),
        (
            OperationKind::ReceiptCreate,
            Some(1),
            FINGERPRINT.to_owned(),
            RecoveryProtocol::Web5,
        ),
        (
            OperationKind::ReceiptPost,
            Some(0),
            FINGERPRINT.to_owned(),
            RecoveryProtocol::Web5,
        ),
        (
            OperationKind::ReceiptUpdate,
            Some(1),
            FINGERPRINT.to_uppercase(),
            RecoveryProtocol::Web5,
        ),
        (
            OperationKind::ReceiptUpdate,
            Some(1),
            FINGERPRINT.to_owned(),
            RecoveryProtocol::Readback,
        ),
    ] {
        assert!(
            PendingWrite::journaled(scope(42), protocol, kind, target, fingerprint, None).is_err()
        );
    }
}

#[test]
fn commits_require_frozen_identity_and_correlated_valid_outcome() {
    let pending = journal(RecoveryProtocol::Web5);
    let pending = pending.record();
    let expected = identity(pending);
    let wrong_owner = scope(43);
    for mismatch in [
        JournalIdentity {
            scope: &wrong_owner,
            ..expected
        },
        JournalIdentity {
            operation_id: uuid::Uuid::new_v4(),
            ..expected
        },
        JournalIdentity {
            protocol: RecoveryProtocol::Web4,
            ..expected
        },
        JournalIdentity {
            kind: OperationKind::ReceiptPost,
            ..expected
        },
        JournalIdentity {
            method: "POST",
            ..expected
        },
        JournalIdentity {
            route_scope: "/api/v1/goods-receipts",
            ..expected
        },
        JournalIdentity {
            target_id: Some(1),
            ..expected
        },
        JournalIdentity {
            fingerprint: "bad",
            ..expected
        },
    ] {
        assert!(!pending.matches_journal(mismatch));
        assert!(pending.committed(mismatch, TARGET).is_none());
    }
    assert!(pending.committed(expected, TARGET - 1).is_none());
    assert!(pending.committed(expected, 0).is_none());
    assert_eq!(
        pending.committed(expected, TARGET).unwrap().record(),
        pending
    );
}

#[test]
fn not_executed_requires_web5_terminal_certificate_and_matching_fresh_baseline() {
    let pending = journal(RecoveryProtocol::Web5);
    let pending = pending.record();
    let certificate = TerminalCertificate::new(
        uuid::Uuid::new_v4(),
        "WEB5-0042".into(),
        "2026-11-02T09:10:11.1234567Z".into(),
    )
    .unwrap();
    let wrong_certificate = TerminalCertificate::new(
        uuid::Uuid::new_v4(),
        "WEB5-0043".into(),
        "2026-11-02T09:10:11.1234567Z".into(),
    )
    .unwrap();
    let baseline = AuthorizedBaseline::verified(
        pending,
        &certificate,
        pending.scope(),
        OperationKind::ReceiptUpdate,
        Some(TARGET),
    )
    .unwrap();
    assert_eq!(
        pending
            .not_executed(identity(pending), &certificate, &baseline)
            .unwrap()
            .record(),
        pending
    );
    assert!(
        pending
            .not_executed(identity(pending), &wrong_certificate, &baseline)
            .is_none()
    );
    assert!(
        AuthorizedBaseline::verified(
            pending,
            &certificate,
            &scope(43),
            OperationKind::ReceiptUpdate,
            Some(TARGET)
        )
        .is_none()
    );
    assert!(
        AuthorizedBaseline::verified(
            pending,
            &certificate,
            pending.scope(),
            OperationKind::ReceiptUpdate,
            Some(1)
        )
        .is_none()
    );
    let old = journal(RecoveryProtocol::Web4);
    let old = old.record();
    assert!(
        AuthorizedBaseline::verified(
            old,
            &certificate,
            old.scope(),
            OperationKind::ReceiptUpdate,
            Some(TARGET)
        )
        .is_none()
    );
    assert!(
        pending
            .not_executed(identity(old), &certificate, &baseline)
            .is_none()
    );
    for time in [
        "2026-11-02T09:10:11Z",
        "2026-02-29T09:10:11.1234567Z",
        "2026-11-02T24:10:11.1234567Z",
    ] {
        assert!(
            TerminalCertificate::new(uuid::Uuid::new_v4(), "WEB5-0042".into(), time.into())
                .is_none()
        );
    }
    assert!(
        TerminalCertificate::new(
            uuid::Uuid::nil(),
            "WEB5-0042".into(),
            "2026-11-02T09:10:11.1234567Z".into()
        )
        .is_none()
    );
    assert!(
        TerminalCertificate::new(
            uuid::Uuid::new_v4(),
            "with space".into(),
            "2026-11-02T09:10:11.1234567Z".into()
        )
        .is_none()
    );
}

#[test]
fn unjournalled_readback_has_validated_hints_and_cannot_mint_a_recovery_release() {
    const RAW_CODE: &str = " \tSKU-42 \n";
    let prepared = PendingWrite::readback(
        scope(42),
        ReadbackKind::CatalogCreate(Catalog::Products),
        None,
        FINGERPRINT.into(),
        Some(RAW_CODE.into()),
    )
    .unwrap();
    let pending = prepared.record();
    assert_eq!(pending.protocol(), RecoveryProtocol::Readback);
    assert_eq!(pending.method(), "POST");
    assert_eq!(pending.route_scope(), "/api/v1/catalog/products");
    assert_eq!(pending.readback_code(), Some(RAW_CODE));
    let restored = PendingWrite::restore(StoredPending {
        scope: pending.scope().clone(),
        operation_id: &pending.operation_id().to_string(),
        protocol: pending.protocol(),
        kind: pending.kind(),
        method: pending.method(),
        route_scope: pending.route_scope(),
        target_id: pending.target_id(),
        fingerprint: pending.fingerprint().to_owned(),
        draft_id: None,
        readback_code: pending.readback_code().map(str::to_owned),
    })
    .unwrap();
    assert_eq!(restored.readback_code(), Some(RAW_CODE));
    for invalid in [
        " \t\u{a0}".to_owned(),
        "SKU\0-42".to_owned(),
        "😊".repeat(65),
    ] {
        assert!(
            PendingWrite::readback(
                scope(42),
                ReadbackKind::CatalogCreate(Catalog::Products),
                None,
                FINGERPRINT.into(),
                Some(invalid),
            )
            .is_err()
        );
    }
    assert!(
        pending
            .committed(identity(journal(RecoveryProtocol::Web5).record()), TARGET)
            .is_none()
    );
    assert!(
        PendingWrite::readback(
            scope(42),
            ReadbackKind::CatalogUpdate(Catalog::Products),
            Some(1),
            FINGERPRINT.into(),
            Some("SKU-42".into())
        )
        .is_err()
    );
    assert!(
        PendingWrite::readback(
            scope(42),
            ReadbackKind::CatalogSetActive(Catalog::Products),
            Some(i64::MAX),
            FINGERPRINT.into(),
            None
        )
        .is_err()
    );
    assert!(
        PendingWrite::readback(
            scope(42),
            ReadbackKind::SecurityMutation,
            None,
            FINGERPRINT.into(),
            Some("raw\nvalue".into())
        )
        .is_err()
    );

    let attempted: DispatchPermit = prepared.admit();
    assert!(attempted.acknowledged(&scope(43)).is_none());
    let attempt = journal(RecoveryProtocol::Web4).admit();
    assert_eq!(attempt.record().target_id(), Some(TARGET));
    assert_eq!(attempt.not_sent().record().target_id(), Some(TARGET));
}

#[test]
fn a_reserved_attempt_can_be_claimed_for_dispatch_only_once() {
    let attempt = journal(RecoveryProtocol::Web4).admit();
    let observed = std::thread::scope(|threads| {
        let first = threads.spawn(|| attempt.claim_dispatch());
        let second = threads.spawn(|| attempt.claim_dispatch());
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(observed.into_iter().filter(|claimed| *claimed).count(), 1);
    assert!(!attempt.claim_dispatch());
}
