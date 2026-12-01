//! Printable snapshots from the authorized Receipt and Sales detail contracts.

use api_client::dto::{DocumentStatus, ReceiptDetail, SalesDetail};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Wrapped content lines apart from the fixed title and footer. The column
/// header consumes a line on every page, including metadata and totals pages.
const PAGE_LINES: usize = 42;
const LABEL_VALUE_WIDTH: usize = 70;

type Fields = Vec<(&'static str, String)>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrintKind {
    Receipt,
    Sales,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintIdentity {
    pub kind: PrintKind,
    pub id: i64,
    pub version: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintDocument {
    pub identity: PrintIdentity,
    pub pages: Vec<PrintPage>,
    // A wrapping boundary can coincide with a hard newline. Retain the input
    // text so freshness comparisons also notice changes hidden by wrapping.
    source: PrintSource,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PrintSource {
    references: Fields,
    rows: Vec<Vec<String>>,
    totals: Fields,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrintColumn {
    pub label: &'static str,
    pub width: u16,
    pub numeric: bool,
}

impl PrintColumn {
    const fn text(label: &'static str, width: u16) -> Self {
        Self {
            label,
            width,
            numeric: false,
        }
    }

    const fn number(label: &'static str, width: u16) -> Self {
        Self {
            label,
            width,
            numeric: true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintRow {
    pub cells: Vec<String>,
    pub height: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintPage {
    pub title: &'static str,
    pub metadata: Fields,
    pub columns: Vec<PrintColumn>,
    pub rows: Vec<PrintRow>,
    pub totals: Fields,
    pub number: usize,
    pub count: usize,
}

impl PrintPage {
    pub fn page_mark(&self) -> String {
        format!("Trang {} / {}", self.number, self.count)
    }

    pub fn content_height(&self) -> usize {
        1 + fields_height(&self.metadata)
            + self.rows.iter().map(|row| row.height).sum::<usize>()
            + fields_height(&self.totals)
    }
}

impl PrintDocument {
    pub fn receipt(detail: &ReceiptDetail) -> Self {
        let identity = PrintIdentity {
            kind: PrintKind::Receipt,
            id: detail.receipt_id.get(),
            version: detail.version.as_str().to_owned(),
        };
        let header = header(
            &identity,
            &detail.receipt_number,
            detail.receipt_date.as_str(),
            detail.status,
            detail.posted_at_utc.as_ref().map(|time| time.as_str()),
        );
        let mut references = vec![
            (
                "Kho",
                reference(
                    detail.warehouse_id.get(),
                    detail.warehouse_display_name.as_deref(),
                    detail.warehouse_is_active,
                ),
            ),
            (
                "Nhân viên",
                reference(
                    detail.employee_id.get(),
                    detail.employee_display_name.as_deref(),
                    detail.employee_is_active,
                ),
            ),
        ];
        if let Some(note) = &detail.note {
            references.push(("Ghi chú", note.clone()));
        }
        let columns = vec![
            PrintColumn::number("STT", 4),
            PrintColumn::text("Sản phẩm", 44),
            PrintColumn::number("Số lượng", 20),
            PrintColumn::number("Đơn giá nhập", 21),
        ];
        let rows = detail
            .lines
            .iter()
            .map(|line| {
                vec![
                    line.line_number.get().to_string(),
                    reference(
                        line.product_id.get(),
                        line.product_display_name.as_deref(),
                        line.product_is_active,
                    ),
                    line.quantity.as_str().to_owned(),
                    line.unit_cost.as_str().to_owned(),
                ]
            })
            .collect();
        assemble(
            identity,
            "Phiếu nhập kho",
            header,
            columns,
            PrintSource {
                references,
                rows,
                totals: Vec::new(),
            },
        )
    }

    pub fn sales(detail: &SalesDetail) -> Self {
        let identity = PrintIdentity {
            kind: PrintKind::Sales,
            id: detail.sale_id.get(),
            version: detail.version.as_str().to_owned(),
        };
        let header = header(
            &identity,
            &detail.sale_number,
            detail.sale_date.as_str(),
            detail.status,
            detail.posted_at_utc.as_ref().map(|time| time.as_str()),
        );
        let mut references = vec![
            (
                "Khách hàng",
                reference(
                    detail.customer_id.get(),
                    detail.customer_display_name.as_deref(),
                    detail.customer_is_active,
                ),
            ),
            (
                "Kho",
                reference(
                    detail.warehouse_id.get(),
                    detail.warehouse_display_name.as_deref(),
                    detail.warehouse_is_active,
                ),
            ),
            (
                "Nhân viên",
                reference(
                    detail.employee_id.get(),
                    detail.employee_display_name.as_deref(),
                    detail.employee_is_active,
                ),
            ),
        ];
        if let Some(note) = &detail.note {
            references.push(("Ghi chú", note.clone()));
        }
        let posted = detail.status == DocumentStatus::Posted;
        let mut columns = vec![
            PrintColumn::number("STT", 4),
            PrintColumn::text("Sản phẩm / ĐVT", if posted { 25 } else { 42 }),
            PrintColumn::number("Số lượng", if posted { 12 } else { 18 }),
            PrintColumn::number("Đơn giá bán", if posted { 14 } else { 21 }),
            PrintColumn::number("Thành tiền", if posted { 14 } else { 23 }),
        ];
        if posted {
            columns.extend([
                PrintColumn::number("Đơn giá vốn", 14),
                PrintColumn::number("Giá vốn", 14),
            ]);
        }
        let rows = detail
            .lines
            .iter()
            .map(|line| {
                let product = reference(
                    line.product_id.get(),
                    line.product_display_name.as_deref(),
                    line.product_is_active,
                );
                let gift = if line.is_gift { "\nHàng tặng" } else { "" };
                let mut cells = vec![
                    line.line_no.get().to_string(),
                    format!("{product}\nĐVT: {}{gift}", line.unit),
                    line.qty.as_str().to_owned(),
                    line.unit_price.as_str().to_owned(),
                    line.line_amount.as_str().to_owned(),
                ];
                if posted {
                    cells.extend([
                        line.posted_unit_cost
                            .as_ref()
                            .map_or_else(String::new, |cost| cost.as_str().to_owned()),
                        line.cost_amount
                            .as_ref()
                            .map_or_else(String::new, |cost| cost.as_str().to_owned()),
                    ]);
                }
                cells
            })
            .collect();
        let mut totals = vec![("Tổng tiền", detail.total_amount.as_str().to_owned())];
        if let Some(total) = &detail.total_cost {
            totals.push(("Tổng giá vốn", total.as_str().to_owned()));
        }
        if let Some(profit) = &detail.gross_profit {
            totals.push(("Lãi gộp", profit.as_str().to_owned()));
        }
        assemble(
            identity,
            "Phiếu bán hàng",
            header,
            columns,
            PrintSource {
                references,
                rows,
                totals,
            },
        )
    }
}

fn header(
    identity: &PrintIdentity,
    number: &str,
    date: &str,
    status: DocumentStatus,
    posted_at: Option<&str>,
) -> Fields {
    let status = match status {
        DocumentStatus::Draft => "Nháp trên máy chủ",
        DocumentStatus::Posted => "Đã ghi sổ",
    };
    let mut fields = vec![
        ("Nguồn", "Máy chủ · chi tiết chứng từ".to_owned()),
        ("Số chứng từ", format!("{number} · ID {}", identity.id)),
        ("Ngày chứng từ", date.to_owned()),
        ("Trạng thái", status.to_owned()),
        ("Phiên bản", identity.version.clone()),
    ];
    if let Some(time) = posted_at {
        fields.push(("Ghi sổ lúc (UTC)", time.to_owned()));
    }
    fields
}

fn reference(id: i32, label: Option<&str>, active: bool) -> String {
    let identity = format!(
        "ID {id}{}",
        if active {
            ""
        } else {
            " · ngừng hoạt động"
        }
    );
    label.map_or_else(|| identity.clone(), |label| format!("{label} ({identity})"))
}

fn assemble(
    identity: PrintIdentity,
    title: &'static str,
    header: Fields,
    mut columns: Vec<PrintColumn>,
    source: PrintSource,
) -> PrintDocument {
    // Keep even the largest contract decimal on one line. Both renderers
    // use these widths for every occurrence of the column.
    for row in &source.rows {
        for (column, value) in columns.iter_mut().zip(row) {
            if column.numeric {
                column.width = column
                    .width
                    .max(u16::try_from(value.width()).unwrap_or(u16::MAX));
            }
        }
    }
    let mut paginator = Paginator::new(title, header, columns);
    for (key, value) in &source.references {
        paginator.field(key, value, false);
    }
    for cells in &source.rows {
        paginator.row(cells);
    }
    if fields_height(&source.totals) > paginator.remaining() {
        paginator.next_page();
    }
    for (key, value) in &source.totals {
        paginator.field(key, value, true);
    }
    PrintDocument {
        identity,
        pages: paginator.finish(),
        source,
    }
}

struct Paginator {
    layout: PrintPage,
    pages: Vec<PrintPage>,
    remaining: usize,
}

impl Paginator {
    fn new(title: &'static str, metadata: Fields, columns: Vec<PrintColumn>) -> Self {
        let layout = PrintPage {
            title,
            metadata,
            columns,
            rows: Vec::new(),
            totals: Vec::new(),
            number: 0,
            count: 0,
        };
        let mut pager = Self {
            layout,
            pages: Vec::new(),
            remaining: 0,
        };
        pager.next_page();
        pager
    }

    fn content_capacity(&self) -> usize {
        PAGE_LINES - self.layout.content_height()
    }

    fn remaining(&self) -> usize {
        self.remaining
    }

    fn next_page(&mut self) {
        self.remaining = self.content_capacity();
        self.pages.push(self.layout.clone());
    }

    fn ensure_room(&mut self, lines: usize) {
        if self.remaining == 0 || (lines <= self.content_capacity() && lines > self.remaining) {
            self.next_page();
        }
    }

    fn field(&mut self, label: &'static str, value: &str, total: bool) {
        let wrapped = wrap(value, LABEL_VALUE_WIDTH);
        let mut start = 0;
        while start < wrapped.len() {
            self.ensure_room(wrapped.len() - start);
            let end = (start + self.remaining).min(wrapped.len());
            let page = self.pages.last_mut().expect("initialized page");
            let fields = if total {
                &mut page.totals
            } else {
                &mut page.metadata
            };
            fields.push((label, wrapped[start..end].join("\n")));
            self.remaining -= end - start;
            start = end;
        }
    }

    fn row(&mut self, cells: &[String]) {
        let cells: Vec<_> = cells
            .iter()
            .zip(&self.layout.columns)
            .map(|(cell, column)| wrap(cell, usize::from(column.width)))
            .collect();
        let height = cells.iter().map(Vec::len).max().unwrap_or(1);
        let mut start = 0;
        while start < height {
            self.ensure_room(height - start);
            let end = (start + self.remaining).min(height);
            let cells = cells
                .iter()
                .map(|cell| {
                    cell.get(start..end.min(cell.len()))
                        .unwrap_or_default()
                        .join("\n")
                })
                .collect();
            self.pages
                .last_mut()
                .expect("initialized page")
                .rows
                .push(PrintRow {
                    cells,
                    height: end - start,
                });
            self.remaining -= end - start;
            start = end;
        }
    }

    fn finish(mut self) -> Vec<PrintPage> {
        let count = self.pages.len();
        for (index, page) in self.pages.iter_mut().enumerate() {
            page.number = index + 1;
            page.count = count;
        }
        self.pages
    }
}

fn fields_height(fields: &Fields) -> usize {
    fields
        .iter()
        .map(|(_, value)| value.split('\n').count())
        .sum()
}

fn wrap(value: &str, width: usize) -> Vec<String> {
    let printable = value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', "    ");
    let mut lines = Vec::new();
    for mut part in printable.split('\n') {
        while !part.is_empty() {
            let mut used = 0;
            let mut end = 0;
            let mut word_break = None;
            for (index, grapheme) in part.grapheme_indices(true) {
                used += grapheme.width();
                if used > width && index > 0 {
                    break;
                }
                end = index + grapheme.len();
                if grapheme.chars().all(char::is_whitespace) {
                    word_break = Some(end);
                }
            }
            if end < part.len()
                && let Some(word_break) = word_break
            {
                end = word_break;
            }
            lines.push(part[..end].to_owned());
            if end == part.len() {
                break;
            }
            part = &part[end..];
        }
        if part.is_empty() {
            lines.push(String::new());
        }
    }
    lines
}
