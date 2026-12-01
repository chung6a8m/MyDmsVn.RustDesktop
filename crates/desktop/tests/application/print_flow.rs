use api_client::dto::{ReceiptDetail, SalesDetail, decode_success};
use mydmsvn_desktop::printing::{PrintDocument, PrintKind};
use serde_json::{Value, json};

const RECEIPT: &str =
    include_str!("../../../../contracts/fixtures/web3-v1/receipt-get-posted-response.json");
const SALES: &str =
    include_str!("../../../../contracts/fixtures/web2-v1/sales-get-posted-response.json");
const SALES_DRAFT: &str =
    include_str!("../../../../contracts/fixtures/web2-v1/sales-get-draft-response.json");

#[test]
fn receipt_uses_selected_identity_and_server_fields_without_inventing_a_total() {
    let detail: ReceiptDetail = decode_success(RECEIPT).unwrap();
    let print = PrintDocument::receipt(&detail);
    assert_eq!(print.identity.kind, PrintKind::Receipt);
    assert_eq!(print.identity.id, 9_007_199_254_740_993);
    assert_eq!(print.identity.version, "AAAAAAAAAAM=");
    let page = &print.pages[0];
    assert_eq!(page.title, "Phiếu nhập kho");
    assert_eq!(page.page_mark(), "Trang 1 / 1");
    assert!(
        page.metadata
            .iter()
            .any(|(label, value)| *label == "Nguồn" && value.contains("Máy chủ"))
    );
    assert!(page.metadata.iter().any(|(_, value)| value == "2024-02-29"));
    assert!(
        page.metadata
            .iter()
            .any(|(_, value)| value == "Nhập hàng — đã kiểm đếm")
    );
    assert!(
        page.metadata
            .iter()
            .any(|(_, value)| value == "2026-11-01T02:03:04.1234567Z")
    );
    assert!(page.rows[0].cells.iter().any(|value| value == "0.0000"));
    assert!(page.rows[1].cells.iter().any(|value| value == "12.3456"));
    assert!(page.totals.is_empty());
}

#[test]
fn sales_print_displays_the_original_gift_and_eight_place_cost_only_when_posted() {
    let detail: SalesDetail = decode_success(SALES).unwrap();
    let print = PrintDocument::sales(&detail);
    assert_eq!(print.identity.kind, PrintKind::Sales);
    assert_eq!(print.identity.id, i64::MAX);
    let page = &print.pages[0];
    assert_eq!(page.rows.len(), 3);
    assert!(
        page.rows[2]
            .cells
            .iter()
            .any(|value| value.contains("Hàng tặng"))
    );
    assert!(page.rows[2].cells.iter().any(|value| value == "3.0000"));
    assert!(page.rows[2].cells.iter().any(|value| value == "1.00000001"));
    assert!(page.totals.iter().any(|(_, value)| value == "2.5001"));
    assert!(page.totals.iter().any(|(_, value)| value == "-0.7500"));

    let detail: SalesDetail = decode_success(SALES_DRAFT).unwrap();
    let draft = PrintDocument::sales(&detail);
    let page = &draft.pages[0];
    assert!(
        page.metadata
            .iter()
            .any(|(_, value)| value.contains("Nháp"))
    );
    assert_eq!(page.totals.len(), 1);
    assert!(
        page.columns
            .iter()
            .all(|column| !column.label.to_lowercase().contains("vốn"))
    );
    assert_ne!(draft, print);
}

#[test]
fn pages_repeat_authoritative_identity_and_preserve_order_and_long_vietnamese_text() {
    let mut fixture: Value = serde_json::from_str(SALES).unwrap();
    let label = "Kho Ước Nguyễn — sản phẩm Đắk Lắk".repeat(5);
    let note = format!("{}\n{}", label.repeat(2), "Giao Hà Nội\n".repeat(48));
    fixture["data"]["note"] = json!(note);
    let template = fixture["data"]["lines"][0].clone();
    fixture["data"]["lines"] = Value::Array(
        (1..=200)
            .map(|index| {
                let mut line = template.clone();
                line["lineNo"] = json!(index);
                line["saleLineId"] = json!((9_007_199_254_740_993_i64 + index).to_string());
                line["productDisplayName"] = json!(label);
                line
            })
            .collect(),
    );
    let detail: SalesDetail = decode_success(&fixture.to_string()).unwrap();
    let print = PrintDocument::sales(&detail);
    assert!(print.pages.len() > 8);
    let first = &print.pages[0];
    let mut positions = Vec::new();
    let mut note_blocks = Vec::new();
    for (number, page) in print.pages.iter().enumerate() {
        assert_eq!(
            page.page_mark(),
            format!("Trang {} / {}", number + 1, print.pages.len())
        );
        assert_eq!(page.columns, first.columns);
        assert!(
            page.metadata
                .iter()
                .any(|(_, value)| value.contains("SA0000000042"))
        );
        assert!(
            page.metadata
                .iter()
                .any(|(_, value)| value == print.identity.version.as_str())
        );
        assert!(page.content_height() <= 42);
        for (field, value) in &page.metadata {
            if field.starts_with("Ghi chú") {
                note_blocks.push(value.replace('\n', ""));
            }
        }
        for row in &page.rows {
            assert!(row.height >= 1);
            if !row.cells[0].is_empty() {
                positions.push(row.cells[0].parse::<i32>().unwrap());
            }
            let cell = &row.cells[1];
            assert!(
                !cell
                    .lines()
                    .any(|line| line.starts_with(['\u{0301}', '\u{0303}']))
            );
        }
        if number + 1 < print.pages.len() {
            assert!(page.totals.is_empty());
        }
    }
    assert_eq!(positions, (1..=200).collect::<Vec<_>>());
    assert!(note_blocks.len() > 1);
    assert_eq!(note_blocks.join(""), note.replace('\n', ""));
}

#[test]
fn a_changed_label_under_the_same_rowversion_changes_the_document() {
    let detail: SalesDetail = decode_success(SALES).unwrap();
    let first = PrintDocument::sales(&detail);
    let mut fixture: Value = serde_json::from_str(SALES).unwrap();
    fixture["data"]["lines"][0]["productDisplayName"] = json!("SP104 - Tên hiện hành");
    let changed: SalesDetail = decode_success(&fixture.to_string()).unwrap();
    let second = PrintDocument::sales(&changed);
    assert_eq!(first.identity, second.identity);
    assert_ne!(first, second);
}

#[test]
fn maximum_authoritative_decimal_lexemes_stay_in_one_cell_line() {
    let mut fixture: Value = serde_json::from_str(SALES).unwrap();
    let line = &mut fixture["data"]["lines"][0];
    let cost = "99999999999999999999.99999999";
    let qty = "99999999999999.9999";
    let price = "999999999999999.9999";
    line["postedUnitCost"] = json!(cost);
    line["qty"] = json!(qty);
    line["unitPrice"] = json!(price);
    let detail: SalesDetail = decode_success(&fixture.to_string()).unwrap();
    let print = PrintDocument::sales(&detail);
    let page = &print.pages[0];
    for expected in [cost, qty, price] {
        let (column, _) = page
            .columns
            .iter()
            .zip(&page.rows[0].cells)
            .find(|(_, value)| *value == expected)
            .expect("exact amount should appear uninterrupted in a cell");
        assert!(column.numeric && usize::from(column.width) >= expected.len());
    }
}
