use std::path::PathBuf;

use api_client::{auth::SessionClient, receipt, sales, transport::ClientError};
use client_core::drafts::Scope;

use crate::{
    diagnostics::{self, Event},
    document_workflow::DocumentSession,
    printing::{PrintDocument, PrintKind},
};

#[cfg(windows)]
#[path = "printing_windows.rs"]
mod native;

#[cfg(not(windows))]
mod native {
    use std::path::Path;

    use super::*;

    pub(super) fn enumerate() -> Result<Vec<PrinterChoice>, PrintFailure> {
        Err(PrintFailure::Unavailable)
    }

    pub(super) fn submit(
        _preview: &PrintDocument,
        _printer: &str,
        _path: Option<&Path>,
        _current: impl Fn() -> bool,
    ) -> Result<(), PrintFailure> {
        Err(PrintFailure::Unavailable)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PrinterChoice {
    pub(crate) name: String,
    pub(crate) available: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PrintFailure {
    Unavailable,
    SessionChanged,
    ChangedDocument,
    Forbidden,
    Cancelled,
    Spool,
}

pub(crate) async fn printers() -> Result<Vec<PrinterChoice>, PrintFailure> {
    tokio::task::spawn_blocking(native::enumerate)
        .await
        .map_err(|_| PrintFailure::Unavailable)?
}

pub(crate) async fn print_authorized(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    preview: PrintDocument,
    printer: String,
) -> Result<(), PrintFailure> {
    let result = print_to(client, generation, scope, preview, printer, None).await;
    diagnostics::record(match result {
        Ok(()) => Event::PrintQueued,
        Err(PrintFailure::Cancelled) => Event::PrintCancelled,
        Err(PrintFailure::Unavailable) => Event::PrintUnavailable,
        Err(PrintFailure::SessionChanged | PrintFailure::Forbidden) => Event::PrintAccessDenied,
        Err(PrintFailure::ChangedDocument) => Event::PrintPreviewChanged,
        Err(PrintFailure::Spool) => Event::PrintSpoolFailed,
    });
    result
}

async fn print_to(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    preview: PrintDocument,
    printer: String,
    output: Option<PathBuf>,
) -> Result<(), PrintFailure> {
    let session = DocumentSession {
        client,
        generation,
        scope,
    };
    if !session.is_current() {
        return Err(PrintFailure::SessionChanged);
    }
    let id = preview.identity.id;
    let fresh = match preview.identity.kind {
        PrintKind::Receipt => receipt::get(client, generation, scope, id)
            .await
            .map(|detail| PrintDocument::receipt(&detail)),
        PrintKind::Sales => sales::get(client, generation, scope, id)
            .await
            .map(|detail| PrintDocument::sales(&detail)),
    }
    .map_err(|failure| match failure.error {
        ClientError::Forbidden => PrintFailure::Forbidden,
        ClientError::SessionChanged | ClientError::AuthenticationRequired => {
            PrintFailure::SessionChanged
        }
        ClientError::Http(404) => PrintFailure::ChangedDocument,
        _ => PrintFailure::Unavailable,
    })?;
    if !session.is_current() {
        return Err(PrintFailure::SessionChanged);
    }
    if fresh != preview {
        return Err(PrintFailure::ChangedDocument);
    }
    let client = client.clone();
    let scope = scope.clone();
    tokio::task::spawn_blocking(move || {
        let session = DocumentSession {
            client: &client,
            generation,
            scope: &scope,
        };
        native::submit(&fresh, &printer, output.as_deref(), || session.is_current())
    })
    .await
    .map_err(|_| PrintFailure::Spool)?
}

#[cfg(test)]
mod tests;
