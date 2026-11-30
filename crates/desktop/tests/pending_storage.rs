use std::{
    fs,
    sync::{Arc, Barrier},
    thread,
};

use client_core::{
    drafts::{Draft, Scope},
    recovery::{
        Catalog, Fence, OperationKind, PendingWrite, PreparedWrite, ReadbackKind, RecoveryProtocol,
    },
};
use mydmsvn_desktop::storage::pending::{PendingError, PendingStore, ReleaseResult, Reservation};
use rusqlite::Connection;

const EPOCH: &str = "11111111-2222-4333-8444-555555555555";
const FINGERPRINT: &str = "506d037bfd166b73e39b65939204d9830714934c3b98d1d78911b5ec3a8e1292";

fn scope(actor: i32) -> Scope {
    Scope::from_verified_context("https://example.test", EPOCH, actor).unwrap()
}

fn journal(owner: Scope) -> PreparedWrite {
    PendingWrite::journaled(
        owner,
        RecoveryProtocol::Web5,
        OperationKind::ReceiptUpdate,
        Some(9_007_199_254_740_993),
        FINGERPRINT.into(),
        Some(Draft::receipt_sample().id),
    )
    .unwrap()
}

#[test]
fn reservation_survives_reopen_and_global_fence_hides_other_owner_details() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pending.sqlite3");
    let owner = scope(42);
    let mut store = PendingStore::open(&path).unwrap();
    assert_eq!(store.inspect(None).unwrap(), Fence::Clear);
    let prepared = journal(owner.clone());
    let expected = prepared.record().clone();
    let Reservation::Reserved(attempt) = store.reserve(prepared).unwrap() else {
        panic!("initial reservation");
    };
    assert_eq!(attempt.record(), &expected);
    drop(store);
    drop(attempt);

    let mut store = PendingStore::open(&path).unwrap();
    assert_eq!(
        store.inspect(Some(&owner)).unwrap(),
        Fence::Owned(expected.clone())
    );
    assert_eq!(store.inspect(None).unwrap(), Fence::OtherOwner);
    for other in [
        scope(43),
        Scope::from_verified_context("https://other.test", EPOCH, 42).unwrap(),
        Scope::from_verified_context(
            "https://example.test",
            "01111111-2222-4333-8444-555555555555",
            42,
        )
        .unwrap(),
    ] {
        assert_eq!(store.inspect(Some(&other)).unwrap(), Fence::OtherOwner);
        assert!(matches!(
            store.reserve(journal(other)).unwrap(),
            Reservation::Fenced
        ));
    }
    assert!(matches!(
        store.reserve(journal(owner)).unwrap(),
        Reservation::Fenced
    ));
}

#[test]
fn concurrent_first_open_and_reservations_admit_exactly_one_attempt() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pending.sqlite3");
    let ready = Arc::new(Barrier::new(2));
    let jobs = [42, 43].map(|actor| {
        let path = path.clone();
        let ready = Arc::clone(&ready);
        thread::spawn(move || {
            ready.wait();
            let mut store = PendingStore::open(&path).unwrap();
            store.reserve(journal(scope(actor))).unwrap()
        })
    });
    let results = jobs.map(|job| job.join().unwrap());
    assert_eq!(
        results
            .iter()
            .filter(|res| matches!(res, Reservation::Reserved(_)))
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|res| matches!(res, Reservation::Fenced))
            .count(),
        1
    );
}

#[test]
fn stale_release_checks_full_record_including_the_draft_and_catalog_hint() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pending.sqlite3");
    let owner = scope(42);
    let mut store = PendingStore::open(&path).unwrap();
    let Reservation::Reserved(attempt) = store.reserve(journal(owner.clone())).unwrap() else {
        panic!("initial reservation");
    };
    let permit = attempt.not_sent();
    let changed_draft_id = Draft::receipt_sample().id;
    let injector = Connection::open(&path).unwrap();
    injector
        .execute(
            "UPDATE pending_write SET draft_id = ?1",
            [changed_draft_id.as_uuid().to_string()],
        )
        .unwrap();
    assert_eq!(store.release(&permit).unwrap(), ReleaseResult::Changed);
    let Fence::Owned(still_pending) = store.inspect(Some(&owner)).unwrap() else {
        panic!("fenced");
    };
    assert_eq!(still_pending.draft_id(), Some(changed_draft_id));
    injector
        .execute(
            "UPDATE pending_write SET draft_id = ?1",
            [permit.record().draft_id().unwrap().as_uuid().to_string()],
        )
        .unwrap();
    assert_eq!(store.release(&permit).unwrap(), ReleaseResult::Released);
    assert_eq!(store.release(&permit).unwrap(), ReleaseResult::Changed);

    let catalog = PendingWrite::readback(
        owner.clone(),
        ReadbackKind::CatalogCreate(Catalog::Products),
        None,
        FINGERPRINT.into(),
        Some("SKU-42".into()),
    )
    .unwrap();
    let Reservation::Reserved(attempt) = store.reserve(catalog).unwrap() else {
        panic!("new reservation");
    };
    let permit = attempt.acknowledged(&owner).unwrap();
    injector
        .execute("UPDATE pending_write SET readback_code = 'SKU-43'", [])
        .unwrap();
    assert_eq!(store.release(&permit).unwrap(), ReleaseResult::Changed);
    let Fence::Owned(still_pending) = store.inspect(Some(&owner)).unwrap() else {
        panic!("fenced");
    };
    assert_eq!(still_pending.readback_code(), Some("SKU-43"));
}

#[test]
fn database_and_row_corruption_fail_closed_instead_of_becoming_a_clean_fence() {
    let directory = tempfile::tempdir().unwrap();
    let broken = directory.path().join("broken.sqlite3");
    for bytes in [b"".as_slice(), b"malformed file"] {
        fs::write(&broken, bytes).unwrap();
        assert!(PendingStore::open(&broken).is_err());
        assert_eq!(fs::read(&broken).unwrap(), bytes);
    }

    let path = directory.path().join("pending.sqlite3");
    let owner = scope(42);
    let mut store = PendingStore::open(&path).unwrap();
    let Reservation::Reserved(attempt) = store.reserve(journal(owner.clone())).unwrap() else {
        panic!("initial reservation");
    };
    let permit = attempt.not_sent();
    let injector = Connection::open(&path).unwrap();
    injector
        .execute("UPDATE pending_write SET route_scope = '/wrong-route'", [])
        .unwrap();
    assert!(matches!(
        store.inspect(None),
        Err(PendingError::InvalidRecord)
    ));
    assert!(store.inspect(Some(&owner)).is_err());
    assert!(store.reserve(journal(owner.clone())).is_err());
    assert!(store.release(&permit).is_err());
    let rows: i64 = injector
        .query_row("SELECT count(*) FROM pending_write", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    drop(store);

    injector.pragma_update(None, "user_version", 99).unwrap();
    assert!(matches!(
        PendingStore::open(&path),
        Err(PendingError::UnsupportedSchema(99))
    ));
}

#[test]
fn an_aborted_reservation_never_yields_a_dispatch_permit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pending.sqlite3");
    let owner = scope(42);
    let mut store = PendingStore::open(&path).unwrap();
    let injector = Connection::open(&path).unwrap();
    injector
        .execute_batch(
            "CREATE TRIGGER fail_reservation BEFORE INSERT ON pending_write
         BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
    assert!(store.reserve(journal(owner.clone())).is_err());
    assert_eq!(store.inspect(Some(&owner)).unwrap(), Fence::Clear);
    injector
        .execute_batch("DROP TRIGGER fail_reservation;")
        .unwrap();
    assert!(matches!(
        store.reserve(journal(owner)).unwrap(),
        Reservation::Reserved(_)
    ));
}

#[test]
fn layout_corruption_and_reset_leave_the_pending_slot_intact() {
    use mydmsvn_desktop::storage::layout::{self, Layout};

    let directory = tempfile::tempdir().unwrap();
    let layout_dir = directory.path().join("layout");
    let pending_path = directory.path().join("pending.sqlite3");
    let owner = scope(42);
    let default_layout = Layout {
        root: None,
        active: None,
    };
    layout::save(&layout_dir, &owner, default_layout.clone()).unwrap();
    let mut pending_store = PendingStore::open(&pending_path).unwrap();
    let Reservation::Reserved(attempt) = pending_store.reserve(journal(owner.clone())).unwrap()
    else {
        panic!("initial reservation");
    };
    let expected = attempt.record().clone();
    drop(pending_store);
    drop(attempt);

    fs::write(layout::path(&layout_dir, &owner), b"bad JSON").unwrap();
    assert!(layout::load(&layout_dir, &owner).is_err());
    layout::save(&layout_dir, &owner, default_layout).unwrap();
    assert_eq!(
        PendingStore::open(&pending_path)
            .unwrap()
            .inspect(Some(&owner))
            .unwrap(),
        Fence::Owned(expected)
    );
}
