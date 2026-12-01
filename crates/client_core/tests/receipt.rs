use client_core::{
    drafts::{DraftBody, DraftLine, LineId, Scope, StoredDraft},
    receipt::{
        ReceiptDraft, ReceiptField, ReceiptReference, ReceiptServerBaseline, ReceiptServerLine,
        ReceiptSettlement,
    },
    workspace::{Failure, Message, Outcome, Workspace},
};

fn reference(id: i32) -> ReceiptReference {
    ReceiptReference {
        id,
        label: id.to_string(),
    }
}

fn complete_draft() -> ReceiptDraft {
    let mut draft = ReceiptDraft::default();
    draft.receipt_date = "2024-02-29".into();
    draft.warehouse = Some(reference(1));
    draft.employee = Some(reference(2));
    let line = &mut draft.lines[0];
    line.product = Some(reference(3));
    line.quantity = "00.5000".into();
    line.unit_cost = "0.0001".into();
    draft
}

#[test]
fn preview_rounds_each_line_and_reports_duplicates_at_their_stable_ids() {
    let mut draft = complete_draft();
    let original = draft.lines[0].id;
    let next = draft.add_line().unwrap();
    draft.lines[1].product = Some(reference(4));
    draft.lines[1].quantity = "0.5".into();
    draft.lines[1].unit_cost = "0.0001".into();
    assert_eq!(draft.preview_total().as_deref(), Some("0.0002"));
    assert!(draft.move_line(next, 0));
    assert_eq!(draft.lines[1].id, original);
    draft.lines[1].product = Some(reference(4));
    let errors = draft.validate_submission().unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.line == Some(original)
                && error.field == ReceiptField::DuplicateProduct)
    );
    assert!(draft.remove_line(next));
    assert_ne!(draft.add_line(), Some(next));
}

#[test]
fn sync_uses_saved_lexemes_and_does_not_conflate_absent_and_empty_note() {
    let mut draft = complete_draft();
    let submission = draft.validate_submission().unwrap();
    assert_eq!(submission.lines[0].quantity, "0.5000");
    draft.set_server_baseline(Some(ReceiptServerBaseline::Draft {
        receipt_id: 19,
        version: "AAAAAAAAAAE=".into(),
        submission,
        lines: vec![ReceiptServerLine {
            product_id: 3,
            receipt_line_id: 20,
        }],
    }));
    assert!(draft.is_synced());
    draft.note = Some(String::new());
    assert!(!draft.is_synced());
    draft.note = None;
    draft.lines[0].quantity = "0.5".into();
    assert!(draft.is_synced());
}

#[test]
fn legacy_conversion_preserves_unresolved_product_text_and_quantity() {
    let draft = ReceiptDraft::from_sample(&[DraftLine {
        id: LineId(8),
        cells: ["Cà phê".into(), "2.3750".into()],
    }])
    .unwrap();
    assert_eq!(draft.lines[0].id, LineId(8));
    assert_eq!(
        draft.lines[0].legacy_product_text.as_deref(),
        Some("Cà phê")
    );
    assert_eq!(draft.lines[0].quantity, "2.3750");
    assert!(draft.lines[0].product.is_none());
    assert!(draft.lines[0].unit_cost.is_empty());
}

#[test]
fn durable_settlement_supersedes_a_late_local_save_without_replacing_edits() {
    let scope = Scope::from_verified_context(
        "https://example.test",
        "11111111-2222-4333-8444-555555555555",
        1,
    )
    .unwrap();
    let mut workspace = Workspace::default();
    let restore = workspace.update(Message::Session(Some(scope))).unwrap();
    workspace.update(Message::Completed(
        restore.task().clone(),
        Ok(Outcome::Restored(Vec::new())),
    ));
    let (tab, id) = workspace.new_receipt_document();
    workspace.update(Message::EditReceipt(tab, Box::new(complete_draft())));
    let first = workspace.update(Message::Save(tab)).unwrap();
    workspace.update(Message::Completed(
        first.task().clone(),
        Ok(Outcome::Saved(1)),
    ));
    let mut durable = workspace.draft(id).unwrap().clone();
    let DraftBody::Receipt(receipt) = &mut durable.body else {
        unreachable!()
    };
    receipt.set_settlement(
        Some(ReceiptServerBaseline::Draft {
            receipt_id: 19,
            version: "AAAAAAAAAAE=".into(),
            submission: receipt.validate_submission().unwrap(),
            lines: vec![ReceiptServerLine {
                product_id: 3,
                receipt_line_id: 20,
            }],
        }),
        ReceiptSettlement {
            operation_id: uuid::Uuid::new_v4(),
            committed: true,
        },
    );
    let mut edited = complete_draft();
    edited.note = Some("unsaved now".into());
    workspace.update(Message::EditReceipt(tab, Box::new(edited)));
    let late = workspace.update(Message::Save(tab)).unwrap();
    let context = workspace.context().unwrap();
    assert!(workspace.apply_receipt_baseline(
        &context,
        StoredDraft {
            draft: durable,
            revision: 2
        }
    ));
    workspace.update(Message::Completed(
        late.task().clone(),
        Err(Failure::RevisionConflict),
    ));
    assert_eq!(workspace.revision(id), Some(2));
    assert!(workspace.is_dirty(id));
    let (_, receipt) = workspace.receipt_by_tab(tab).unwrap();
    assert_eq!(receipt.note.as_deref(), Some("unsaved now"));
    assert_eq!(receipt.baseline().unwrap().receipt_id(), 19);
    assert!(!receipt.is_synced());
}

#[test]
fn settlement_adoption_does_not_advance_past_an_external_raw_edit() {
    let scope = Scope::from_verified_context(
        "https://example.test",
        "11111111-2222-4333-8444-555555555555",
        1,
    )
    .unwrap();
    let mut workspace = Workspace::default();
    let restore = workspace.update(Message::Session(Some(scope))).unwrap();
    workspace.update(Message::Completed(
        restore.task().clone(),
        Ok(Outcome::Restored(Vec::new())),
    ));
    let (tab, id) = workspace.new_receipt_document();
    workspace.update(Message::EditReceipt(tab, Box::new(complete_draft())));
    let save = workspace.update(Message::Save(tab)).unwrap();
    workspace.update(Message::Completed(
        save.task().clone(),
        Ok(Outcome::Saved(1)),
    ));

    let context = workspace.context().unwrap();
    let mut settled = workspace.draft(id).unwrap().clone();
    let DraftBody::Receipt(receipt) = &mut settled.body else {
        unreachable!()
    };
    receipt.set_settlement(
        Some(ReceiptServerBaseline::Draft {
            receipt_id: 19,
            version: "AAAAAAAAAAE=".into(),
            submission: receipt.validate_submission().unwrap(),
            lines: vec![ReceiptServerLine {
                product_id: 3,
                receipt_line_id: 20,
            }],
        }),
        ReceiptSettlement {
            operation_id: uuid::Uuid::new_v4(),
            committed: true,
        },
    );
    assert!(workspace.apply_receipt_baseline(
        &context,
        StoredDraft {
            draft: settled.clone(),
            revision: 2
        }
    ));

    let DraftBody::Receipt(external) = &mut settled.body else {
        unreachable!()
    };
    external.note = Some("edited from another process".into());
    assert!(!workspace.apply_receipt_baseline(
        &context,
        StoredDraft {
            draft: settled.clone(),
            revision: 3
        }
    ));
    let DraftBody::Receipt(external) = &mut settled.body else {
        unreachable!()
    };
    external.set_settlement(
        external.baseline().cloned(),
        ReceiptSettlement {
            operation_id: uuid::Uuid::new_v4(),
            committed: false,
        },
    );
    let reload = StoredDraft {
        draft: settled,
        revision: 4,
    };
    assert!(!workspace.apply_receipt_baseline(&context, reload.clone()));
    assert_eq!(workspace.revision(id), Some(2));
    assert_eq!(workspace.receipt_by_tab(tab).unwrap().1.note, None);

    assert!(workspace.reload_receipt(&context, reload.clone()));
    assert_eq!(workspace.revision(id), Some(4));
    assert_eq!(
        workspace.receipt_by_tab(tab).unwrap().1.note.as_deref(),
        Some("edited from another process")
    );
    assert!(!workspace.is_dirty(id));
    let mut unsaved = workspace.receipt_by_tab(tab).unwrap().1.clone();
    unsaved.note = Some("new edit after reload".into());
    workspace.update(Message::EditReceipt(tab, Box::new(unsaved)));
    assert!(!workspace.reload_receipt(
        &context,
        StoredDraft {
            revision: 5,
            ..reload
        }
    ));
    assert_eq!(
        workspace.receipt_by_tab(tab).unwrap().1.note.as_deref(),
        Some("new edit after reload")
    );
}
