use crate::drafts::Scope;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Phase {
    #[default]
    SignedOut,
    SigningIn,
    Active,
    Refreshing,
    ReauthenticationRequired,
    SigningOut,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionUser {
    pub user_id: i32,
    pub username: String,
    pub display_name: Option<String>,
}

/// Public session state. A verified scope can survive expiration so an editor
/// can preserve its in-process local draft while the user signs in again.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionView {
    pub generation: u64,
    pub phase: Phase,
    pub user: Option<SessionUser>,
    pub scope: Option<Scope>,
}

impl SessionView {
    pub fn can_send(&self) -> bool {
        matches!(self.phase, Phase::Active | Phase::Refreshing)
    }
}
