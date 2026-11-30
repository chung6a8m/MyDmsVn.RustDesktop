use crate::catalog::{CatalogField, CatalogInputError, identity_errors, optional_error};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CustomerForm {
    pub code: String,
    pub name: String,
    pub address: Option<String>,
    pub phone: Option<String>,
    pub tax_code: Option<String>,
}

impl CustomerForm {
    pub fn errors(&self) -> Vec<(CatalogField, CatalogInputError)> {
        identity_errors(&self.code, &self.name)
            .chain(
                [
                    optional_error(CatalogField::Address, self.address.as_deref(), 500),
                    optional_error(CatalogField::Phone, self.phone.as_deref(), 64),
                    optional_error(CatalogField::TaxCode, self.tax_code.as_deref(), 32),
                ]
                .into_iter()
                .flatten(),
            )
            .collect()
    }
}
