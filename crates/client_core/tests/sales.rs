use client_core::{
    drafts::LineId,
    sales::{SalesDraft, SalesField, SalesReference},
};

fn sale() -> SalesDraft {
    let mut draft = SalesDraft::default();
    draft.sale_date = "2024-02-29".into();
    let reference = |id| SalesReference {
        id,
        label: format!("#{id}"),
    };
    draft.customer = Some(reference(1));
    draft.warehouse = Some(reference(2));
    draft.employee = Some(reference(3));
    let added = draft.add_line().unwrap();
    assert!(draft.move_line(added, 0));
    for line in &mut draft.lines {
        line.product = Some(reference(4));
        line.qty = "00.5000".into();
        line.unit_price = "0.0001".into();
    }
    draft.lines[0].is_gift = true;
    draft
}

#[test]
fn duplicate_products_and_gifts_keep_distinct_ui_lines_and_preview_only_revenue() {
    let mut draft = sale();
    let submission = draft.validate_submission().unwrap();
    assert_eq!(
        submission
            .lines
            .iter()
            .map(|line| line.sale_line_id)
            .collect::<Vec<_>>(),
        [0, 0]
    );
    assert_eq!(
        submission
            .lines
            .iter()
            .map(|line| line.product_id)
            .collect::<Vec<_>>(),
        [4, 4]
    );
    assert_eq!(draft.preview_total().as_deref(), Some("0.0001"));
    let removed = draft.lines[0].id;
    assert!(draft.remove_line(removed));
    assert_eq!(draft.lines[0].id, LineId(1));
    assert_ne!(draft.add_line(), Some(removed));
}

#[test]
fn rejects_unrepresentable_quantity_for_a_repeated_product() {
    let mut draft = sale();
    for line in &mut draft.lines {
        line.qty = "99999999999999.9999".into();
    }
    let errors = draft.validate_submission().unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.field == SalesField::Quantity
                && error.line == Some(draft.lines[1].id))
    );
}
