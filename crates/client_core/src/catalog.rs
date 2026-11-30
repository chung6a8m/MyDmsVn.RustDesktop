use std::collections::HashSet;

pub use crate::products::ProductInputError as CatalogInputError;
use crate::products::{ProductQueries, ProductQueryTicket, ProductViewKey, label_errors};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ReferenceCatalog {
    Warehouse,
    Customer,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ReferenceKey {
    catalog: ReferenceCatalog,
    id: i32,
}

impl ReferenceKey {
    pub fn new(catalog: ReferenceCatalog, id: i32) -> Option<Self> {
        (id > 0).then_some(Self { catalog, id })
    }

    pub fn catalog(self) -> ReferenceCatalog {
        self.catalog
    }

    pub fn id(self) -> i32 {
        self.id
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReferenceOption {
    pub key: ReferenceKey,
    pub code: String,
    pub name: String,
}

pub struct ReferencePicker {
    catalog: ReferenceCatalog,
    view: Option<ProductViewKey>,
    queries: ProductQueries,
    items: Vec<ReferenceOption>,
    selected: Option<ReferenceKey>,
}

impl ReferencePicker {
    pub fn new(catalog: ReferenceCatalog) -> Self {
        Self {
            catalog,
            view: None,
            queries: ProductQueries::default(),
            items: Vec::new(),
            selected: None,
        }
    }

    pub fn begin(&mut self, view: ProductViewKey) -> ProductQueryTicket {
        if self
            .view
            .as_ref()
            .is_some_and(|old| old.workspace != view.workspace || old.tab != view.tab)
        {
            self.selected = None;
        }
        self.items.clear();
        self.view = Some(view.clone());
        self.queries.begin(view)
    }

    pub fn apply(
        &mut self,
        ticket: &ProductQueryTicket,
        view: &ProductViewKey,
        items: Vec<ReferenceOption>,
    ) -> bool {
        if !self.accepts(ticket, view) {
            return false;
        }
        let mut ids = HashSet::new();
        if !items
            .iter()
            .all(|item| item.key.catalog() == self.catalog && ids.insert(item.key.id()))
        {
            return false;
        }
        self.items = items;
        true
    }

    pub fn accepts(&self, ticket: &ProductQueryTicket, view: &ProductViewKey) -> bool {
        self.queries.accepts(ticket, view)
    }

    pub fn options(&self) -> &[ReferenceOption] {
        &self.items
    }

    pub fn confirm(&mut self, id: i32) -> Option<ReferenceKey> {
        let selection = self.items.iter().find(|item| item.key.id() == id)?.key;
        self.selected = Some(selection);
        Some(selection)
    }

    pub fn selected(&self) -> Option<ReferenceKey> {
        self.selected
    }

    pub fn invalidate(&mut self) {
        self.items.clear();
        self.queries.invalidate();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CatalogField {
    Code,
    Name,
    Address,
    Phone,
    TaxCode,
}

pub(crate) fn identity_errors(
    code: &str,
    name: &str,
) -> impl Iterator<Item = (CatalogField, CatalogInputError)> {
    [
        (CatalogField::Code, label_errors(code, 32)),
        (CatalogField::Name, label_errors(name, 256)),
    ]
    .into_iter()
    .flat_map(|(field, errors)| errors.map(move |error| (field, error)))
}

pub(crate) fn optional_error(
    field: CatalogField,
    text: Option<&str>,
    limit: usize,
) -> Option<(CatalogField, CatalogInputError)> {
    text.is_some_and(|text| text.encode_utf16().count() > limit)
        .then_some((field, CatalogInputError::MaximumLength))
}
