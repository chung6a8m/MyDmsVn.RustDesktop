use client_core::{
    drafts::{Draft, DraftBody, Scope},
    recovery::{OperationKind, PendingWrite, PreparedWrite, RecoveryProtocol},
    sales::{
        SalesField, SalesPostedDetail, SalesReference, SalesServerBaseline, SalesServerLine,
        SalesSubmission,
    },
};
use mydmsvn_desktop::storage::drafts::{DraftStore, Error};

#[test]
fn terminal_recovery_does_not_rebind_an_externally_deleted_line_to_a_new_server_id() {
    let directory = tempfile::tempdir().unwrap();
    let mut store = DraftStore::open(&directory.path().join("drafts.sqlite3")).unwrap();
    let draft = draft();
    store.save(&scope(1), &draft, 0).unwrap();
    let snapshot = store.get(&scope(1), draft.id).unwrap().unwrap();
    let create = record(1, &draft, OperationKind::SalesCreate);
    assert!(
        store
            .capture_sales_dispatch(create.record(), &snapshot)
            .unwrap()
    );
    let DraftBody::Sales(sales) = &draft.body else {
        unreachable!()
    };
    let first_line = sales.lines[0].id;
    let submission = sales.validate_submission().unwrap();
    let original = baseline(submission.clone(), &[101, 102]);
    let saved = store
        .commit_sales_outcome(create.record(), &original)
        .unwrap();

    let update = record(1, &draft, OperationKind::SalesUpdate);
    assert!(
        store
            .capture_sales_dispatch(update.record(), &saved)
            .unwrap()
    );
    let fresh = baseline(submission, &[103, 102]);
    let refreshed = store
        .settle_sales_not_executed(update.record(), Some(&fresh))
        .unwrap();
    let DraftBody::Sales(sales) = &refreshed.draft.body else {
        unreachable!()
    };
    assert_eq!(sales.server_line_id(first_line), Some(101));
    assert!(
        sales
            .validate_submission()
            .unwrap_err()
            .iter()
            .any(|error| error.line == Some(first_line) && error.field == SalesField::LineIdentity)
    );
    assert!(
        !store
            .capture_sales_dispatch(
                record(1, &draft, OperationKind::SalesUpdate).record(),
                &refreshed
            )
            .unwrap()
    );
    let retained_line = sales.lines[1].id;
    assert!(matches!(
        store.adopt_sales_baseline(&scope(2), &refreshed, &fresh),
        Err(Error::RevisionConflict)
    ));
    assert!(matches!(
        store.adopt_sales_baseline(&scope(1), &saved, &fresh),
        Err(Error::RevisionConflict)
    ));
    assert!(matches!(
        store.adopt_sales_baseline(&scope(1), &refreshed, &original),
        Err(Error::InvalidSettlement)
    ));
    let adopted = store
        .adopt_sales_baseline(&scope(1), &refreshed, &fresh)
        .unwrap();
    let DraftBody::Sales(sales) = &adopted.draft.body else {
        unreachable!()
    };
    assert_ne!(sales.lines[0].id, first_line);
    assert_eq!(sales.server_line_id(sales.lines[0].id), Some(103));
    assert_eq!(sales.lines[1].id, retained_line);
    assert_eq!(sales.server_line_id(retained_line), Some(102));
    assert!(sales.is_synced());
}

fn scope(actor: i32) -> Scope {
    Scope::from_verified_context(
        "https://example.test",
        "11111111-2222-4333-8444-555555555555",
        actor,
    )
    .unwrap()
}

fn draft() -> Draft {
    let mut draft = Draft::sales();
    let DraftBody::Sales(sales) = &mut draft.body else {
        unreachable!()
    };
    let reference = |id| SalesReference {
        id,
        label: format!("#{id}"),
    };
    sales.sale_date = "2024-02-29".into();
    sales.customer = Some(reference(1));
    sales.warehouse = Some(reference(2));
    sales.employee = Some(reference(3));
    sales.add_line().unwrap();
    for line in &mut sales.lines {
        line.product = Some(reference(4));
        line.qty = "1".into();
        line.unit_price = "2".into();
    }
    draft
}

fn record(owner: i32, draft: &Draft, kind: OperationKind) -> PreparedWrite {
    PendingWrite::journaled(
        scope(owner),
        RecoveryProtocol::Web5,
        kind,
        (!kind.is_create()).then_some(42),
        "a".repeat(64),
        Some(draft.id),
    )
    .unwrap()
}

fn baseline(mut submission: SalesSubmission, ids: &[i64]) -> SalesServerBaseline {
    for (line, id) in submission.lines.iter_mut().zip(ids) {
        line.sale_line_id = *id;
    }
    let lines = ids
        .iter()
        .map(|id| SalesServerLine {
            sale_line_id: *id,
            product_id: 4,
            unit: "kg".into(),
            line_amount: "2.0000".into(),
            posted_unit_cost: None,
            cost_amount: None,
        })
        .collect();
    SalesServerBaseline::Draft {
        sale_id: 42,
        sale_number: "SA0000000042".into(),
        version: "AAAAAAAAAAE=".into(),
        submission,
        lines,
        total_amount: "4.0000".into(),
    }
}

#[test]
fn recovered_sales_ids_follow_frozen_duplicate_line_order_after_local_reorder() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("drafts.sqlite3");
    let mut store = DraftStore::open(&path).unwrap();
    let mut draft = draft();
    let DraftBody::Sales(sales) = &draft.body else {
        unreachable!()
    };
    let sale = baseline(
        sales.validate_submission().unwrap(),
        &[9007199254740993, 9007199254740994],
    );
    let first = sales.lines[0].id;
    let second = sales.lines[1].id;
    store.save(&scope(1), &draft, 0).unwrap();
    let frozen = store.get(&scope(1), draft.id).unwrap().unwrap();
    let create = record(1, &draft, OperationKind::SalesCreate);
    let other = record(2, &draft, OperationKind::SalesCreate);
    assert!(
        !store
            .capture_sales_dispatch(other.record(), &frozen)
            .unwrap()
    );
    assert!(
        store
            .capture_sales_dispatch(create.record(), &frozen)
            .unwrap()
    );

    let DraftBody::Sales(sales) = &mut draft.body else {
        unreachable!()
    };
    assert!(sales.move_line(second, 0));
    store.save(&scope(1), &draft, 1).unwrap();
    drop(store);
    let mut store = DraftStore::open(&path).unwrap();
    let settled = store.commit_sales_outcome(create.record(), &sale).unwrap();
    let DraftBody::Sales(sales) = &settled.draft.body else {
        unreachable!()
    };
    assert_eq!(sales.lines[0].id, second);
    assert_eq!(sales.server_line_id(first), Some(9007199254740993));
    assert_eq!(sales.server_line_id(second), Some(9007199254740994));
    assert!(!sales.is_synced());
    assert_eq!(
        store.commit_sales_outcome(create.record(), &sale).unwrap(),
        settled
    );
}

#[test]
fn post_ack_detail_can_be_added_but_never_erased_or_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let mut store = DraftStore::open(&directory.path().join("drafts.sqlite3")).unwrap();
    let draft = draft();
    store.save(&scope(1), &draft, 0).unwrap();
    let snapshot = store.get(&scope(1), draft.id).unwrap().unwrap();
    let create = record(1, &draft, OperationKind::SalesCreate);
    assert!(
        store
            .capture_sales_dispatch(create.record(), &snapshot)
            .unwrap()
    );
    let DraftBody::Sales(sales) = &draft.body else {
        unreachable!()
    };
    let saved = baseline(sales.validate_submission().unwrap(), &[101, 102]);
    let snapshot = store.commit_sales_outcome(create.record(), &saved).unwrap();
    let post = record(1, &draft, OperationKind::SalesPost);
    assert!(
        store
            .capture_sales_dispatch(post.record(), &snapshot)
            .unwrap()
    );
    let make_posted = |detail| SalesServerBaseline::Posted {
        sale_id: 42,
        version: "AAAAAAAAAAI=".into(),
        posted_at_utc: "2024-02-29T12:00:00Z".into(),
        detail,
    };
    let none = make_posted(None);
    let acknowledged = store.commit_sales_outcome(post.record(), &none).unwrap();
    let SalesServerBaseline::Draft { mut lines, .. } = saved else {
        unreachable!()
    };
    for line in &mut lines {
        line.posted_unit_cost = Some("0.12345678".into());
        line.cost_amount = Some("0.1235".into());
    }
    let detail = SalesPostedDetail {
        sale_number: "SA0000000042".into(),
        total_amount: "4".into(),
        total_cost: "0.2470".into(),
        gross_profit: "3.7530".into(),
        lines,
    };
    let enriched = store
        .commit_sales_outcome(post.record(), &make_posted(Some(detail.clone())))
        .unwrap();
    assert_eq!(enriched.revision, acknowledged.revision + 1);
    assert_eq!(
        store.commit_sales_outcome(post.record(), &none).unwrap(),
        enriched
    );
    let changed = SalesPostedDetail {
        total_cost: "0".into(),
        ..detail
    };
    assert!(matches!(
        store.commit_sales_outcome(post.record(), &make_posted(Some(changed))),
        Err(Error::InvalidSettlement)
    ));
}
