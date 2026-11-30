//! WEB5 resolution, including a structurally checked operator certificate.

use client_core::recovery::{PendingWrite, RecoveryProtocol, TerminalCertificate};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    auth::{OperationProfile, SessionClient},
    dto::{UtcInstant, decode_object, decode_success},
    web4::{RecoveryResult, UnknownReason, WireState, WireStatus, invalid, read, require},
};

pub use crate::web4::TerminalEvidence;

pub async fn resolve(
    client: &SessionClient,
    generation: u64,
    record: &PendingWrite,
) -> RecoveryResult {
    if record.protocol() != RecoveryProtocol::Web5 || client.profile() != OperationProfile::Web5 {
        return RecoveryResult::Unknown(UnknownReason::WrongProfile);
    }
    let route = format!("/api/v2/operations/{}/resolution", record.operation_id());
    read(client, generation, record, &route, decode_resolution).await
}

pub(crate) fn decode_resolution(
    record: &PendingWrite,
    raw: &str,
) -> serde_json::Result<RecoveryResult> {
    require(record.protocol() == RecoveryProtocol::Web5)?;
    let wire: WireStatus = decode_success(raw)?;
    require(
        wire.contract_version.as_deref() == Some("web5-resolution-v1")
            && wire
                .actor_user_id
                .is_some_and(|id| id.get() == record.scope().actor()),
    )?;
    let identity = wire.bind(record)?;
    match (wire.state, wire.outcome, wire.terminal.ok_or_else(invalid)?) {
        (WireState::Committed, Some(outcome), None) => identity.commit(outcome.get()),
        (WireState::NotExecuted, None, Some(terminal)) => {
            let wire: TerminalWire = decode_object(terminal.get())?;
            let decision_id = Uuid::parse_str(&wire.decision_id).map_err(|_| invalid())?;
            require(decision_id.to_string() == wire.decision_id)?;
            let certificate = TerminalCertificate::new(
                decision_id,
                wire.case_id,
                wire.decided_at_utc.as_str().to_owned(),
            )
            .ok_or_else(invalid)?;
            Ok(RecoveryResult::NotExecuted(TerminalEvidence::new(
                identity,
                certificate,
            )))
        }
        (WireState::ResultExpired, None, None) => {
            Ok(RecoveryResult::Unknown(UnknownReason::Expired))
        }
        (WireState::ResultUnavailable, None, None) => {
            Ok(RecoveryResult::Unknown(UnknownReason::Unavailable))
        }
        (WireState::Indeterminate, None, None) => {
            Ok(RecoveryResult::Unknown(UnknownReason::Indeterminate))
        }
        _ => Err(invalid()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TerminalWire {
    decision_id: String,
    case_id: String,
    decided_at_utc: UtcInstant,
}
