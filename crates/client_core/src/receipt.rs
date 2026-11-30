use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::drafts::{DraftLine, LineId};

pub(crate) const SCALE: u128 = 10_000;
pub(crate) const MAX_AMOUNT: u128 = 10_u128.pow(28) - 1;
pub const MAX_RECEIPT_LINES: usize = 200;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReceiptReference {
    pub id: i32,
    pub label: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReceiptLine {
    pub id: LineId,
    pub product: Option<ReceiptReference>,
    pub quantity: String,
    pub unit_cost: String,
    pub legacy_product_text: Option<String>,
}

impl ReceiptLine {
    fn blank(id: LineId) -> Self {
        Self {
            id,
            product: None,
            quantity: String::new(),
            unit_cost: String::new(),
            legacy_product_text: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReceiptDraft {
    pub receipt_date: String,
    pub warehouse: Option<ReceiptReference>,
    pub employee: Option<ReceiptReference>,
    pub note: Option<String>,
    pub lines: Vec<ReceiptLine>,
    next_line: u64,
    baseline: Option<ReceiptServerBaseline>,
    last_settled: Option<ReceiptSettlement>,
}

impl Default for ReceiptDraft {
    fn default() -> Self {
        Self {
            receipt_date: String::new(),
            warehouse: None,
            employee: None,
            note: None,
            lines: vec![ReceiptLine::blank(LineId(1))],
            next_line: 2,
            baseline: None,
            last_settled: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptField {
    Date,
    Warehouse,
    Employee,
    Note,
    Lines,
    Product,
    DuplicateProduct,
    Quantity,
    UnitCost,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReceiptInputError {
    pub field: ReceiptField,
    pub line: Option<LineId>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReceiptSubmission {
    pub receipt_date: String,
    pub warehouse_id: i32,
    pub employee_id: i32,
    pub note: Option<String>,
    pub lines: Vec<ReceiptSubmissionLine>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReceiptSubmissionLine {
    pub product_id: i32,
    pub quantity: String,
    pub unit_cost: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReceiptServerLine {
    pub product_id: i32,
    pub receipt_line_id: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ReceiptServerBaseline {
    Draft {
        receipt_id: i64,
        version: String,
        submission: ReceiptSubmission,
        lines: Vec<ReceiptServerLine>,
    },
    Posted {
        receipt_id: i64,
        posted_at_utc: String,
    },
}

impl ReceiptServerBaseline {
    pub fn receipt_id(&self) -> i64 {
        match self {
            Self::Draft { receipt_id, .. } | Self::Posted { receipt_id, .. } => *receipt_id,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.receipt_id() > 0
            && match self {
                Self::Posted { posted_at_utc, .. } => valid_utc(posted_at_utc),
                Self::Draft {
                    version,
                    submission,
                    lines,
                    ..
                } => {
                    let mut ids = HashSet::new();
                    valid_version(version)
                        && submission.is_canonical()
                        && lines.len() == submission.lines.len()
                        && lines.iter().zip(&submission.lines).all(|(server, input)| {
                            server.product_id == input.product_id
                                && server.receipt_line_id > 0
                                && ids.insert(server.receipt_line_id)
                        })
                }
            }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReceiptSettlement {
    pub operation_id: Uuid,
    pub committed: bool,
}

impl ReceiptDraft {
    pub fn from_sample(lines: &[DraftLine]) -> Option<Self> {
        let next_line = lines.iter().map(|line| line.id.0).max()?.checked_add(1)?;
        let draft = Self {
            lines: lines
                .iter()
                .map(|line| ReceiptLine {
                    id: line.id,
                    legacy_product_text: (!line.cells[0].is_empty()).then(|| line.cells[0].clone()),
                    quantity: line.cells[1].clone(),
                    ..ReceiptLine::blank(line.id)
                })
                .collect(),
            next_line,
            ..Self::default()
        };
        draft.is_valid_for_storage().then_some(draft)
    }

    pub fn add_line(&mut self) -> Option<LineId> {
        if self.lines.len() == MAX_RECEIPT_LINES {
            return None;
        }
        let id = LineId(self.next_line);
        self.next_line = self.next_line.checked_add(1)?;
        self.lines.push(ReceiptLine::blank(id));
        Some(id)
    }

    pub fn move_line(&mut self, id: LineId, target_index: usize) -> bool {
        if target_index >= self.lines.len() {
            return false;
        }
        let Some(index) = self.lines.iter().position(|line| line.id == id) else {
            return false;
        };
        let line = self.lines.remove(index);
        self.lines.insert(target_index, line);
        true
    }

    pub fn remove_line(&mut self, id: LineId) -> bool {
        if self.lines.len() <= 1 {
            return false;
        }
        let Some(index) = self.lines.iter().position(|line| line.id == id) else {
            return false;
        };
        self.lines.remove(index);
        true
    }

    pub fn baseline(&self) -> Option<&ReceiptServerBaseline> {
        self.baseline.as_ref()
    }

    pub fn last_settled(&self) -> Option<ReceiptSettlement> {
        self.last_settled
    }

    pub fn set_server_baseline(&mut self, baseline: Option<ReceiptServerBaseline>) {
        self.baseline = baseline;
    }

    pub fn set_settlement(
        &mut self,
        baseline: Option<ReceiptServerBaseline>,
        settlement: ReceiptSettlement,
    ) {
        self.baseline = baseline;
        self.last_settled = Some(settlement);
    }

    pub fn use_durable_state(&mut self, durable: &Self) {
        self.baseline.clone_from(&durable.baseline);
        self.last_settled = durable.last_settled;
        self.next_line = self.next_line.max(durable.next_line);
    }

    pub(crate) fn same_local_content(&self, other: &Self) -> bool {
        self.receipt_date == other.receipt_date
            && self.warehouse == other.warehouse
            && self.employee == other.employee
            && self.note == other.note
            && self.lines == other.lines
            && self.next_line == other.next_line
    }

    pub fn is_valid_for_storage(&self) -> bool {
        let mut ids = HashSet::new();
        (1..=MAX_RECEIPT_LINES).contains(&self.lines.len())
            && self
                .lines
                .iter()
                .all(|line| line.id.0 > 0 && line.id.0 < self.next_line && ids.insert(line.id))
            && self
                .baseline
                .as_ref()
                .is_none_or(ReceiptServerBaseline::is_valid)
            && self
                .last_settled
                .is_none_or(|value| is_operation_id(value.operation_id))
    }

    pub fn validate_submission(&self) -> Result<ReceiptSubmission, Vec<ReceiptInputError>> {
        let mut errors = Vec::new();
        let warehouse = reference_id(self.warehouse.as_ref());
        let employee = reference_id(self.employee.as_ref());
        for (valid, field) in [
            (valid_date(&self.receipt_date), ReceiptField::Date),
            (warehouse.is_some(), ReceiptField::Warehouse),
            (employee.is_some(), ReceiptField::Employee),
            (valid_note(self.note.as_deref()), ReceiptField::Note),
            (
                (1..=MAX_RECEIPT_LINES).contains(&self.lines.len()),
                ReceiptField::Lines,
            ),
        ] {
            if !valid {
                errors.push(ReceiptInputError { field, line: None });
            }
        }
        let mut seen = HashSet::new();
        let mut lines = Vec::new();
        for line in &self.lines {
            let product = reference_id(line.product.as_ref());
            let quantity = decimal(&line.quantity, 14, true);
            let unit_cost = decimal(&line.unit_cost, 15, false);
            let duplicate = product.is_some_and(|id| !seen.insert(id));
            for (valid, field) in [
                (product.is_some(), ReceiptField::Product),
                (!duplicate, ReceiptField::DuplicateProduct),
                (quantity.is_some(), ReceiptField::Quantity),
                (unit_cost.is_some(), ReceiptField::UnitCost),
            ] {
                if !valid {
                    errors.push(ReceiptInputError {
                        field,
                        line: Some(line.id),
                    });
                }
            }
            if let (Some(product_id), Some(quantity), Some(unit_cost)) =
                (product, quantity, unit_cost)
            {
                lines.push(ReceiptSubmissionLine {
                    product_id,
                    quantity: fixed_four(quantity),
                    unit_cost: fixed_four(unit_cost),
                });
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(ReceiptSubmission {
            receipt_date: self.receipt_date.clone(),
            warehouse_id: warehouse.expect("validated warehouse"),
            employee_id: employee.expect("validated employee"),
            note: self.note.clone(),
            lines,
        })
    }

    pub fn is_synced(&self) -> bool {
        matches!((&self.baseline, self.validate_submission()), (Some(ReceiptServerBaseline::Draft { submission, .. }), Ok(current)) if submission == &current)
    }

    pub fn preview_total(&self) -> Option<String> {
        let mut total = 0_u128;
        for line in &self.lines {
            let quantity = decimal(&line.quantity, 14, true)?;
            let cost = decimal(&line.unit_cost, 15, false)?;
            // Exact four-place valuation, rounded per line before summation.
            total = total.checked_add((quantity * cost + SCALE / 2) / SCALE)?;
            if total > MAX_AMOUNT {
                return None;
            }
        }
        Some(fixed_four(total))
    }
}

impl ReceiptSubmission {
    fn is_canonical(&self) -> bool {
        let mut ids = HashSet::new();
        valid_date(&self.receipt_date)
            && valid_note(self.note.as_deref())
            && self.warehouse_id > 0
            && self.employee_id > 0
            && (1..=MAX_RECEIPT_LINES).contains(&self.lines.len())
            && self.lines.iter().all(|line| {
                line.product_id > 0
                    && ids.insert(line.product_id)
                    && decimal(&line.quantity, 14, true)
                        .is_some_and(|value| fixed_four(value) == line.quantity)
                    && decimal(&line.unit_cost, 15, false)
                        .is_some_and(|value| fixed_four(value) == line.unit_cost)
            })
    }
}

fn reference_id(value: Option<&ReceiptReference>) -> Option<i32> {
    value.map(|value| value.id).filter(|id| *id > 0)
}

pub(crate) fn valid_note(note: Option<&str>) -> bool {
    note.is_none_or(|text| !text.contains('\0') && text.encode_utf16().count() <= 1000)
}

pub(crate) fn decimal(text: &str, whole_digits: usize, positive: bool) -> Option<u128> {
    if text.len() > 64 {
        return None;
    }
    let (whole, fraction) = text
        .split_once('.')
        .map_or((text, None), |(whole, fraction)| (whole, Some(fraction)));
    if whole.is_empty() || !whole.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let significant = whole.trim_start_matches('0');
    if significant.len() > whole_digits {
        return None;
    }
    let whole = if significant.is_empty() {
        0
    } else {
        significant.parse::<u128>().ok()?
    };
    let part = match fraction {
        None => 0,
        Some(fraction)
            if (1..=4).contains(&fraction.len())
                && fraction.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            fraction.parse::<u128>().ok()? * 10_u128.pow((4 - fraction.len()) as u32)
        }
        _ => return None,
    };
    let amount = whole * SCALE + part;
    (!positive || amount != 0).then_some(amount)
}

pub(crate) fn fixed_four(value: u128) -> String {
    format!("{}.{:04}", value / SCALE, value % SCALE)
}

fn parts_date(text: &str) -> Option<(u16, u16, u16)> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    Some((
        digits(&bytes[0..4])?,
        digits(&bytes[5..7])?,
        digits(&bytes[8..10])?,
    ))
}

pub(crate) fn valid_date(text: &str) -> bool {
    calendar_date(text) && text != "0001-01-01"
}

fn calendar_date(text: &str) -> bool {
    let Some((year, month, day)) = parts_date(text) else {
        return false;
    };
    let last = match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return false,
    };
    year != 0 && (1..=last).contains(&day)
}

fn digits(value: &[u8]) -> Option<u16> {
    value.iter().try_fold(0_u16, |result, byte| {
        byte.is_ascii_digit()
            .then(|| result * 10 + u16::from(byte - b'0'))
    })
}

pub(crate) fn valid_utc(text: &str) -> bool {
    let Some((date, time)) = text.strip_suffix('Z').and_then(|text| text.split_once('T')) else {
        return false;
    };
    let (clock, fraction) = time
        .split_once('.')
        .map_or((time, None), |(clock, fraction)| (clock, Some(fraction)));
    let clock = clock.as_bytes();
    calendar_date(date)
        && clock.len() == 8
        && clock[2] == b':'
        && clock[5] == b':'
        && digits(&clock[..2]).is_some_and(|value| value < 24)
        && digits(&clock[3..5]).is_some_and(|value| value < 60)
        && digits(&clock[6..]).is_some_and(|value| value < 60)
        && fraction.is_none_or(|value| {
            (1..=7).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit())
        })
}

pub(crate) fn valid_version(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 12
        && bytes[11] == b'='
        && b"AEIMQUYcgkosw048".contains(&bytes[10])
        && bytes[..10]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
}

pub(crate) fn is_operation_id(id: Uuid) -> bool {
    id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122
}
