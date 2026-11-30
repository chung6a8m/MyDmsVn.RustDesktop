use crate::catalog::{CatalogField, CatalogInputError, identity_errors, optional_error};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WarehouseForm {
    pub code: String,
    pub name: String,
    pub address: Option<String>,
}

impl WarehouseForm {
    pub fn errors(&self) -> Vec<(CatalogField, CatalogInputError)> {
        identity_errors(&self.code, &self.name)
            .chain(optional_error(
                CatalogField::Address,
                self.address.as_deref(),
                500,
            ))
            .collect()
    }
}
