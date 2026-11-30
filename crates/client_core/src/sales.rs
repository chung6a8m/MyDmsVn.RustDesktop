use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    drafts::LineId,
    receipt::{
        MAX_AMOUNT, SCALE, decimal, fixed_four, is_operation_id, valid_date, valid_note, valid_utc,
        valid_version,
    },
};

pub const MAX_SALES_LINES: usize = 200;
const MAX_QUANTITY: u128 = 10_u128.pow(18) - 1;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SalesReference {
    pub id: i32,
    pub label: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SalesLine {
    pub id: LineId,
    pub product: Option<SalesReference>,
    pub qty: String,
    pub unit_price: String,
    pub is_gift: bool,
}

impl SalesLine {
    fn blank(id: LineId) -> Self {
        Self {
            id,
            product: None,
            qty: String::new(),
            unit_price: String::new(),
            is_gift: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SalesDraft {
    pub sale_date: String,
    pub customer: Option<SalesReference>,
    pub warehouse: Option<SalesReference>,
    pub employee: Option<SalesReference>,
    pub note: Option<String>,
    pub lines: Vec<SalesLine>,
    next_line: u64,
    baseline: Option<SalesServerBaseline>,
    last_settled: Option<SalesSettlement>,
    bindings: Vec<SalesLineBinding>,
}

impl Default for SalesDraft {
    fn default() -> Self {
        Self {
            sale_date: String::new(),
            customer: None,
            warehouse: None,
            employee: None,
            note: None,
            lines: vec![SalesLine::blank(LineId(1))],
            next_line: 2,
            baseline: None,
            last_settled: None,
            bindings: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SalesField {
    Date,
    Customer,
    Warehouse,
    Employee,
    Note,
    Lines,
    Product,
    Quantity,
    UnitPrice,
    LineIdentity,
    Amount,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SalesInputError {
    pub field: SalesField,
    pub line: Option<LineId>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SalesSubmission {
    pub sale_date: String,
    pub customer_id: i32,
    pub warehouse_id: i32,
    pub employee_id: i32,
    pub note: Option<String>,
    pub lines: Vec<SalesSubmissionLine>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SalesSubmissionLine {
    pub sale_line_id: i64,
    pub product_id: i32,
    pub qty: String,
    pub unit_price: String,
    pub is_gift: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SalesLineBinding {
    pub line_id: LineId,
    pub sale_line_id: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SalesServerLine {
    pub sale_line_id: i64,
    pub product_id: i32,
    pub unit: String,
    pub line_amount: String,
    pub posted_unit_cost: Option<String>,
    pub cost_amount: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SalesPostedDetail {
    pub sale_number: String,
    pub total_amount: String,
    pub total_cost: String,
    pub gross_profit: String,
    pub lines: Vec<SalesServerLine>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SalesServerBaseline {
    Draft {
        sale_id: i64,
        sale_number: String,
        version: String,
        submission: SalesSubmission,
        lines: Vec<SalesServerLine>,
        total_amount: String,
    },
    Posted {
        sale_id: i64,
        version: String,
        posted_at_utc: String,
        detail: Option<SalesPostedDetail>,
    },
}

impl SalesServerBaseline {
    pub fn sale_id(&self) -> i64 {
        match self {
            Self::Draft { sale_id, .. } | Self::Posted { sale_id, .. } => *sale_id,
        }
    }

    pub fn version(&self) -> &str {
        match self {
            Self::Draft { version, .. } | Self::Posted { version, .. } => version,
        }
    }

    pub fn is_valid(&self) -> bool {
        if self.sale_id() <= 0 || !valid_version(self.version()) {
            return false;
        }
        match self {
            Self::Draft {
                sale_number,
                submission,
                lines,
                total_amount,
                ..
            } => {
                valid_sale_number(sale_number)
                    && output_decimal(total_amount, 24, 4)
                    && submission.valid_saved()
                    && lines.len() == submission.lines.len()
                    && lines.iter().zip(&submission.lines).all(|(line, input)| {
                        line.sale_line_id == input.sale_line_id
                            && line.product_id == input.product_id
                            && valid_server_line(line, false)
                    })
            }
            Self::Posted {
                posted_at_utc,
                detail,
                ..
            } => {
                valid_utc(posted_at_utc) && detail.as_ref().is_none_or(SalesPostedDetail::is_valid)
            }
        }
    }
}

impl SalesPostedDetail {
    fn is_valid(&self) -> bool {
        let mut ids = HashSet::new();
        valid_sale_number(&self.sale_number)
            && output_decimal(&self.total_amount, 24, 4)
            && output_decimal(&self.total_cost, 24, 4)
            && output_decimal(
                self.gross_profit
                    .strip_prefix('-')
                    .unwrap_or(&self.gross_profit),
                24,
                4,
            )
            && (1..=MAX_SALES_LINES).contains(&self.lines.len())
            && self
                .lines
                .iter()
                .all(|line| ids.insert(line.sale_line_id) && valid_server_line(line, true))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SalesSettlement {
    pub operation_id: Uuid,
    pub committed: bool,
}

impl SalesDraft {
    pub fn add_line(&mut self) -> Option<LineId> {
        if self.lines.len() >= MAX_SALES_LINES {
            return None;
        }
        let id = LineId(self.next_line);
        self.next_line = self.next_line.checked_add(1)?;
        self.lines.push(SalesLine::blank(id));
        Some(id)
    }

    pub fn move_line(&mut self, id: LineId, index: usize) -> bool {
        if index >= self.lines.len() {
            return false;
        }
        let Some(source) = self.lines.iter().position(|line| line.id == id) else {
            return false;
        };
        let line = self.lines.remove(source);
        self.lines.insert(index, line);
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

    pub fn baseline(&self) -> Option<&SalesServerBaseline> {
        self.baseline.as_ref()
    }

    pub fn last_settled(&self) -> Option<SalesSettlement> {
        self.last_settled
    }

    pub fn server_line_id(&self, id: LineId) -> Option<i64> {
        self.bindings
            .iter()
            .find(|binding| binding.line_id == id)
            .map(|binding| binding.sale_line_id)
    }

    pub fn line_bindings(&self) -> &[SalesLineBinding] {
        &self.bindings
    }

    pub fn requires_review(&self) -> bool {
        let Some(SalesServerBaseline::Draft { lines, .. }) = &self.baseline else {
            return false;
        };
        lines.iter().any(|server| {
            !self
                .bindings
                .iter()
                .any(|binding| binding.sale_line_id == server.sale_line_id)
        }) || self.lines.iter().any(|line| {
            self.server_line_id(line.id)
                .is_some_and(|bound| !lines.iter().any(|server| server.sale_line_id == bound))
        })
    }

    pub fn captured_line_identities(&self) -> Vec<SalesLineBinding> {
        self.lines
            .iter()
            .map(|line| SalesLineBinding {
                line_id: line.id,
                sale_line_id: self.server_line_id(line.id).unwrap_or(0),
            })
            .collect()
    }

    pub fn set_settlement(
        &mut self,
        baseline: Option<SalesServerBaseline>,
        settlement: SalesSettlement,
        bindings: Option<Vec<SalesLineBinding>>,
    ) {
        self.baseline = baseline;
        self.last_settled = Some(settlement);
        if let Some(bindings) = bindings {
            self.bindings = bindings;
        }
    }

    pub fn use_durable_state(&mut self, durable: &Self) {
        self.baseline.clone_from(&durable.baseline);
        self.last_settled = durable.last_settled;
        self.bindings.clone_from(&durable.bindings);
        self.next_line = self.next_line.max(durable.next_line);
    }

    pub(crate) fn same_local_content(&self, other: &Self) -> bool {
        self.sale_date == other.sale_date
            && self.customer == other.customer
            && self.warehouse == other.warehouse
            && self.employee == other.employee
            && self.note == other.note
            && self.lines == other.lines
            && self.next_line == other.next_line
    }

    pub fn same_durable_state(&self, other: &Self) -> bool {
        self.baseline == other.baseline
            && self.last_settled == other.last_settled
            && self.bindings == other.bindings
    }

    /// Replace the editor only after an explicit decision to use the exact
    /// current Draft displayed for a verified terminal recovery.
    pub fn adopt_reviewed_baseline(&self, reviewed: &SalesServerBaseline) -> Option<Self> {
        if self.baseline.as_ref() != Some(reviewed)
            || !self
                .last_settled
                .is_some_and(|settlement| !settlement.committed)
            || !reviewed.is_valid()
        {
            return None;
        }
        let SalesServerBaseline::Draft { submission, .. } = reviewed else {
            return None;
        };
        let mut next_line = self.next_line;
        let mut lines = Vec::with_capacity(submission.lines.len());
        let mut bindings = Vec::with_capacity(submission.lines.len());
        for line in &submission.lines {
            let retained = self
                .bindings
                .iter()
                .find(|binding| binding.sale_line_id == line.sale_line_id);
            let id = if let Some(retained) = retained {
                retained.line_id
            } else {
                let id = LineId(next_line);
                next_line = next_line.checked_add(1)?;
                id
            };
            let prior_product = self
                .lines
                .iter()
                .find(|previous| previous.id == id)
                .and_then(|previous| previous.product.as_ref());
            lines.push(SalesLine {
                id,
                product: Some(reviewed_reference(prior_product, line.product_id)),
                qty: line.qty.clone(),
                unit_price: line.unit_price.clone(),
                is_gift: line.is_gift,
            });
            bindings.push(SalesLineBinding {
                line_id: id,
                sale_line_id: line.sale_line_id,
            });
        }
        let adopted = Self {
            sale_date: submission.sale_date.clone(),
            customer: Some(reviewed_reference(
                self.customer.as_ref(),
                submission.customer_id,
            )),
            warehouse: Some(reviewed_reference(
                self.warehouse.as_ref(),
                submission.warehouse_id,
            )),
            employee: Some(reviewed_reference(
                self.employee.as_ref(),
                submission.employee_id,
            )),
            note: submission.note.clone(),
            lines,
            next_line,
            bindings,
            baseline: self.baseline.clone(),
            last_settled: self.last_settled,
        };
        adopted.is_valid_for_storage().then_some(adopted)
    }

    pub fn is_valid_for_storage(&self) -> bool {
        let mut ids = HashSet::new();
        let mut bound_local = HashSet::new();
        let mut bound_server = HashSet::new();
        (1..=MAX_SALES_LINES).contains(&self.lines.len())
            && self
                .lines
                .iter()
                .all(|line| line.id.0 > 0 && line.id.0 < self.next_line && ids.insert(line.id))
            && self
                .baseline
                .as_ref()
                .is_none_or(SalesServerBaseline::is_valid)
            && self
                .last_settled
                .is_none_or(|value| is_operation_id(value.operation_id))
            && self.bindings.len() <= MAX_SALES_LINES
            && (self.baseline.is_some() || self.bindings.is_empty())
            && self.bindings.iter().all(|binding| {
                binding.line_id.0 > 0
                    && binding.line_id.0 < self.next_line
                    && binding.sale_line_id > 0
                    && bound_local.insert(binding.line_id)
                    && bound_server.insert(binding.sale_line_id)
            })
    }

    pub fn validate_submission(&self) -> Result<SalesSubmission, Vec<SalesInputError>> {
        let [customer, warehouse, employee] = [&self.customer, &self.warehouse, &self.employee]
            .map(|reference| reference_id(reference.as_ref()));
        let saved_ids: HashSet<i64> = match &self.baseline {
            Some(SalesServerBaseline::Draft { lines, .. }) => {
                lines.iter().map(|line| line.sale_line_id).collect()
            }
            _ => HashSet::new(),
        };
        let review_required = saved_ids
            .iter()
            .any(|id| !self.bindings.iter().any(|line| line.sale_line_id == *id));
        let mut errors: Vec<_> = [
            (valid_date(&self.sale_date), SalesField::Date),
            (customer.is_some(), SalesField::Customer),
            (warehouse.is_some(), SalesField::Warehouse),
            (employee.is_some(), SalesField::Employee),
            (valid_note(self.note.as_deref()), SalesField::Note),
            (
                (1..=MAX_SALES_LINES).contains(&self.lines.len()),
                SalesField::Lines,
            ),
            (!review_required, SalesField::LineIdentity),
        ]
        .into_iter()
        .filter_map(|(valid, field)| (!valid).then_some(SalesInputError { field, line: None }))
        .collect();
        let mut sum_qty = HashMap::<i32, u128>::new();
        let mut total = 0_u128;
        let mut lines = Vec::new();
        for line in &self.lines {
            let sale_line_id = self.server_line_id(line.id).unwrap_or(0);
            let product = reference_id(line.product.as_ref());
            let qty = decimal(&line.qty, 14, true);
            let price = decimal(&line.unit_price, 15, false);
            let within_quantity = if let (Some(product), Some(qty)) = (product, qty) {
                let amount = sum_qty.entry(product).or_default();
                *amount += qty;
                *amount <= MAX_QUANTITY
            } else {
                true
            };
            if let (Some(qty), Some(price)) = (qty, price) {
                total += revenue(qty, price, line.is_gift);
            }
            for (valid, field) in [
                (product.is_some(), SalesField::Product),
                (
                    sale_line_id == 0 || saved_ids.contains(&sale_line_id),
                    SalesField::LineIdentity,
                ),
                (qty.is_some() && within_quantity, SalesField::Quantity),
                (price.is_some(), SalesField::UnitPrice),
                (total <= MAX_AMOUNT, SalesField::Amount),
            ] {
                if !valid {
                    errors.push(SalesInputError {
                        field,
                        line: Some(line.id),
                    });
                }
            }
            if let (Some(product_id), Some(qty), Some(price)) = (product, qty, price) {
                lines.push(SalesSubmissionLine {
                    sale_line_id,
                    product_id,
                    qty: fixed_four(qty),
                    unit_price: fixed_four(price),
                    is_gift: line.is_gift,
                });
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(SalesSubmission {
            sale_date: self.sale_date.clone(),
            customer_id: customer.expect("validated customer"),
            warehouse_id: warehouse.expect("validated warehouse"),
            employee_id: employee.expect("validated employee"),
            note: self.note.clone(),
            lines,
        })
    }

    pub fn is_synced(&self) -> bool {
        matches!((&self.baseline, self.validate_submission()), (Some(SalesServerBaseline::Draft { submission, .. }), Ok(current)) if submission == &current)
    }

    pub fn preview_total(&self) -> Option<String> {
        let mut total = 0_u128;
        for line in &self.lines {
            total = total.checked_add(revenue(
                decimal(&line.qty, 14, true)?,
                decimal(&line.unit_price, 15, false)?,
                line.is_gift,
            ))?;
            if total > MAX_AMOUNT {
                return None;
            }
        }
        Some(fixed_four(total))
    }
}

impl SalesSubmission {
    fn valid_saved(&self) -> bool {
        let mut ids = HashSet::new();
        valid_date(&self.sale_date)
            && valid_note(self.note.as_deref())
            && [self.customer_id, self.warehouse_id, self.employee_id]
                .into_iter()
                .all(|id| id > 0)
            && (1..=MAX_SALES_LINES).contains(&self.lines.len())
            && self.lines.iter().all(|line| {
                line.sale_line_id > 0
                    && ids.insert(line.sale_line_id)
                    && line.product_id > 0
                    && decimal(&line.qty, 14, true)
                        .is_some_and(|value| fixed_four(value) == line.qty)
                    && decimal(&line.unit_price, 15, false)
                        .is_some_and(|value| fixed_four(value) == line.unit_price)
            })
    }
}

fn reference_id(reference: Option<&SalesReference>) -> Option<i32> {
    reference.map(|reference| reference.id).filter(|id| *id > 0)
}

fn reviewed_reference(previous: Option<&SalesReference>, id: i32) -> SalesReference {
    previous
        .filter(|reference| reference.id == id)
        .cloned()
        .unwrap_or_else(|| SalesReference {
            id,
            label: format!("#{id}"),
        })
}

fn revenue(qty: u128, price: u128, gift: bool) -> u128 {
    if gift {
        0
    } else {
        (qty * price + SCALE / 2) / SCALE
    }
}

fn valid_sale_number(number: &str) -> bool {
    number.strip_prefix("SA").is_some_and(|digits| {
        digits.len() == 10
            && digits != "0000000000"
            && digits.bytes().all(|digit| digit.is_ascii_digit())
    })
}

fn output_decimal(text: &str, digits: usize, scale: usize) -> bool {
    let (whole, part) = text
        .split_once('.')
        .map_or((text, None), |(whole, part)| (whole, Some(part)));
    !whole.is_empty()
        && whole.len() <= digits
        && (whole.len() == 1 || !whole.starts_with('0'))
        && whole.bytes().all(|byte| byte.is_ascii_digit())
        && part.is_none_or(|part| {
            !part.is_empty()
                && part.len() <= scale
                && part.bytes().all(|byte| byte.is_ascii_digit())
        })
}

fn valid_server_line(line: &SalesServerLine, posted: bool) -> bool {
    line.sale_line_id > 0
        && line.product_id > 0
        && !line.unit.trim().is_empty()
        && !line.unit.contains('\0')
        && line.unit.encode_utf16().count() <= 32
        && output_decimal(&line.line_amount, 24, 4)
        && if posted {
            line.posted_unit_cost
                .as_deref()
                .is_some_and(|cost| output_decimal(cost, 20, 8))
                && line
                    .cost_amount
                    .as_deref()
                    .is_some_and(|cost| output_decimal(cost, 24, 4))
        } else {
            line.posted_unit_cost.is_none() && line.cost_amount.is_none()
        }
}
