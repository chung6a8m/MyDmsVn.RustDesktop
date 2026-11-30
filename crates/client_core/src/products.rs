use crate::workspace::{Context, TabId};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProductPageQuery {
    pub search: String,
    pub page_number: i32,
    pub page_size: i32,
    pub include_inactive: bool,
}

impl Default for ProductPageQuery {
    fn default() -> Self {
        Self {
            search: String::new(),
            page_number: 1,
            page_size: 50,
            include_inactive: false,
        }
    }
}

impl ProductPageQuery {
    pub fn is_valid(&self) -> bool {
        self.page_number > 0
            && (1..=200).contains(&self.page_size)
            && self.search.encode_utf16().count() <= 256
            && !self.search.contains('\0')
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProductForm {
    pub code: String,
    pub name: String,
    pub unit: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProductField {
    Code,
    Name,
    Unit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProductInputError {
    Required,
    MaximumLength,
    InvalidCharacter,
}

impl ProductForm {
    pub fn errors(&self) -> Vec<(ProductField, ProductInputError)> {
        [
            (ProductField::Code, self.code.as_str(), 32),
            (ProductField::Name, self.name.as_str(), 256),
            (ProductField::Unit, self.unit.as_str(), 32),
        ]
        .into_iter()
        .flat_map(|(field, text, limit)| label_errors(text, limit).map(move |error| (field, error)))
        .collect()
    }
}

pub(crate) fn label_errors(
    text: &str,
    limit: usize,
) -> impl Iterator<Item = ProductInputError> + use<> {
    [
        (
            text.chars()
                .all(|ch| matches!(ch, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{a0}')),
            ProductInputError::Required,
        ),
        (
            text.encode_utf16().count() > limit,
            ProductInputError::MaximumLength,
        ),
        (text.contains('\0'), ProductInputError::InvalidCharacter),
    ]
    .into_iter()
    .filter_map(|(invalid, error)| invalid.then_some(error))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProductViewKey {
    pub workspace: Context,
    pub tab: TabId,
    pub auth_generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProductQueryTicket {
    view: ProductViewKey,
    sequence: u64,
}

#[derive(Default)]
pub struct ProductQueries {
    latest: Option<ProductQueryTicket>,
    sequence: u64,
}

impl ProductQueries {
    pub fn begin(&mut self, view: ProductViewKey) -> ProductQueryTicket {
        self.sequence += 1;
        let ticket = ProductQueryTicket {
            view,
            sequence: self.sequence,
        };
        self.latest = Some(ticket.clone());
        ticket
    }

    pub fn accepts(&self, ticket: &ProductQueryTicket, current: &ProductViewKey) -> bool {
        &ticket.view == current && self.latest.as_ref() == Some(ticket)
    }

    pub fn invalidate(&mut self) {
        self.latest = None;
    }
}
