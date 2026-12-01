use api_client::auth::{Action, OperationProfile, SessionClient};
use client_core::drafts::Scope;

pub fn require_isolated_mutations() {
    assert_eq!(
        std::env::var("RD_LIVE_ALLOW_MUTATION").as_deref(),
        Ok("isolated-rust-desktop-only")
    );
}

pub async fn login(denied: bool) -> (SessionClient, Scope, u64) {
    let origin = std::env::var("RD_LIVE_ORIGIN").expect("use the isolated fixture launcher");
    assert_eq!(
        url::Url::parse(&origin).unwrap().host_str(),
        Some("localhost")
    );
    let client = SessionClient::new(&origin, OperationProfile::Web5).unwrap();
    let prefix = if denied { "RD_LIVE_DENIED" } else { "RD_LIVE" };
    let view = client
        .start(Action::Login {
            username: std::env::var(format!("{prefix}_USERNAME")).unwrap(),
            password: std::env::var(format!("{prefix}_PASSWORD")).unwrap(),
        })
        .unwrap()
        .run()
        .await
        .unwrap();
    (client, view.scope.unwrap(), view.generation)
}
