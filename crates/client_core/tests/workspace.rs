use client_core::{
    drafts::{Draft, DraftBody, DraftLine, Scope, StoredDraft},
    workspace::{Effect, Failure, Message, Outcome, Status, Workspace},
};

const ORIGIN: &str = "https://example.test";
const EPOCH: &str = "11111111-2222-4333-8444-555555555555";

fn scope(actor: i32) -> Scope {
    Scope::from_verified_context(ORIGIN, EPOCH, actor).unwrap()
}

fn authenticated() -> Workspace {
    let mut workspace = Workspace::default();
    let restore = workspace.update(Message::Session(Some(scope(1)))).unwrap();
    workspace.update(Message::Completed(
        restore.task().clone(),
        Ok(Outcome::Restored(vec![])),
    ));
    workspace
}

fn lines(draft: &Draft) -> Vec<DraftLine> {
    let DraftBody::ReceiptSample(lines) = &draft.body else {
        panic!("legacy receipt sample")
    };
    lines.clone()
}

#[test]
fn scope_requires_an_exact_https_origin_canonical_epoch_and_positive_actor() {
    for origin in [
        "http://example.test",
        "https://example.test/",
        "https://EXAMPLE.test",
        "https://example.test:443",
        "https://user:secret@example.test",
        "https://example.test/route",
        "https://example.test?secret=x",
        "https://example.test#fragment",
    ] {
        assert!(
            Scope::from_verified_context(origin, EPOCH, 1).is_none(),
            "{origin}"
        );
    }
    assert!(Scope::from_verified_context(ORIGIN, "invalid", 1).is_none());
    assert!(
        Scope::from_verified_context(ORIGIN, "00000000-0000-0000-0000-000000000000", 1).is_none()
    );
    assert!(Scope::from_verified_context(ORIGIN, EPOCH, 0).is_none());
    assert!(Scope::from_verified_context(ORIGIN, EPOCH, -1).is_none());
    assert_eq!(scope(1).origin(), ORIGIN);
}

#[test]
fn restore_and_save_from_old_sessions_do_not_modify_the_current_owner() {
    let mut workspace = Workspace::default();
    let wrong_restore = workspace.update(Message::Session(Some(scope(1)))).unwrap();
    let wrong_draft = Draft::receipt_sample();
    let next_restore = workspace.update(Message::Session(Some(scope(2)))).unwrap();
    workspace.update(Message::Completed(
        wrong_restore.task().clone(),
        Ok(Outcome::Restored(vec![StoredDraft {
            draft: wrong_draft.clone(),
            revision: 1,
        }])),
    ));
    assert!(workspace.draft(wrong_draft.id).is_none());
    assert_eq!(workspace.restore_status(), &Status::Working);
    workspace.update(Message::Completed(
        next_restore.task().clone(),
        Ok(Outcome::Restored(vec![])),
    ));

    let (tab, draft) = workspace.new_receipt();
    let save = workspace.update(Message::Save(tab)).unwrap();
    let reauth = workspace.update(Message::Session(Some(scope(2)))).unwrap();
    let original = match &save {
        Effect::Save { draft, .. } => draft.clone(),
        _ => unreachable!(),
    };
    workspace.update(Message::Completed(
        reauth.task().clone(),
        Ok(Outcome::Restored(vec![StoredDraft {
            draft: original,
            revision: 1,
        }])),
    ));
    assert_ne!(save.task().context, reauth.task().context);
    workspace.update(Message::Completed(
        save.task().clone(),
        Ok(Outcome::Saved(9)),
    ));
    assert_eq!(workspace.revision(draft), Some(1));
}

#[test]
fn line_queries_follow_identity_on_reorder_and_reject_edits_duplicate_tabs_and_replay() {
    let mut workspace = authenticated();
    let (first, draft) = workspace.new_receipt();
    let (second, other_draft) = workspace.new_receipt();
    let mut rows = lines(workspace.draft(draft).unwrap());
    let first_line = rows[0].id;
    let second_line = rows[1].id;
    let for_first = workspace.begin_line_query(first, first_line).unwrap();
    let for_second = workspace.begin_line_query(first, second_line).unwrap();
    rows.swap(0, 1);
    rows[0].cells[0] = "updated".into();
    workspace.update(Message::EditLines(first, rows));
    assert_eq!(workspace.accept_line_query(&for_first), Some(first_line));
    assert_eq!(workspace.accept_line_query(&for_first), None);
    assert_eq!(workspace.accept_line_query(&for_second), None);

    let stale = workspace.begin_line_query(first, first_line).unwrap();
    workspace.update(Message::CloseTab(first));
    assert!(workspace.draft(draft).is_some());
    let reopened = workspace.open_tab(Some(draft)).unwrap();
    assert_ne!(first, reopened);
    assert_ne!(second, reopened);
    let current = workspace.begin_line_query(reopened, first_line).unwrap();
    assert_eq!(workspace.accept_line_query(&stale), None);
    assert_eq!(workspace.accept_line_query(&current), Some(first_line));
    assert_eq!(lines(workspace.draft(other_draft).unwrap())[0].cells[0], "");
}

#[test]
fn a_save_ack_records_only_the_captured_revision_and_delete_is_separate() {
    let mut workspace = authenticated();
    let (tab, id) = workspace.new_receipt();
    let save = workspace.update(Message::Save(tab)).unwrap();
    let mut latest = lines(workspace.draft(id).unwrap());
    latest[0].cells[0] = "mới".into();
    workspace.update(Message::EditLines(tab, latest.clone()));
    workspace.update(Message::CloseTab(tab));
    let reopened = workspace.open_tab(Some(id)).unwrap();
    workspace.update(Message::Completed(
        save.task().clone(),
        Ok(Outcome::Saved(1)),
    ));
    assert_eq!(lines(workspace.draft(id).unwrap()), latest);
    assert_eq!(workspace.revision(id), Some(1));
    assert!(workspace.is_dirty(id));
    assert!(workspace.update(Message::Delete(id)).is_none());
    let retry = workspace.update(Message::Save(reopened)).unwrap();
    workspace.update(Message::Completed(retry.task().clone(), Err(Failure::Busy)));
    assert_eq!(
        workspace.draft_status(id),
        Some(&Status::Failed(Failure::Busy))
    );
    assert_eq!(lines(workspace.draft(id).unwrap()), latest);
    workspace.update(Message::CloseTab(reopened));
    let delete = workspace.update(Message::Delete(id)).unwrap();
    assert!(matches!(
        delete,
        Effect::Delete {
            expected_revision: 1,
            ..
        }
    ));
    assert!(workspace.open_tab(Some(id)).is_none());
    workspace.update(Message::Completed(
        delete.task().clone(),
        Ok(Outcome::Deleted),
    ));
    assert!(workspace.draft(id).is_none());
}

#[test]
fn offline_sample_has_no_owner_and_reconnect_or_restore_emit_zero_mutations() {
    let mut workspace = Workspace::default();
    let (anonymous, _) = workspace.new_receipt();
    assert!(workspace.update(Message::Save(anonymous)).is_none());
    assert!(workspace.update(Message::Restore).is_none());

    let restore = workspace.update(Message::Session(Some(scope(1)))).unwrap();
    assert!(matches!(restore, Effect::Restore(_)));
    let draft = Draft::receipt_sample();
    let id = draft.id;
    let effects: Vec<_> = [
        Message::Completed(
            restore.task().clone(),
            Ok(Outcome::Restored(vec![StoredDraft { draft, revision: 1 }])),
        ),
        Message::ConnectivityChanged(false),
        Message::ConnectivityChanged(true),
        Message::ConnectivityChanged(true),
    ]
    .into_iter()
    .filter_map(|message| workspace.update(message))
    .collect();
    assert_eq!(effects.len(), 0);
    assert!(workspace.online());
    assert!(workspace.draft(id).is_some());
}
