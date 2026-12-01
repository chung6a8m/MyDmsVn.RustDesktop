use api_client::auth::{Action, ClientError, OperationProfile, Phase, SessionClient};

#[test]
fn exact_https_origin_and_initial_generation() {
    for origin in [
        "http://localhost:8443",
        "https://localhost:8443/",
        "https://localHOST:8443",
        "https://localhost:8443/root",
        "https://user@localhost:8443",
        "https://localhost:8443?overlay=1",
    ] {
        assert!(matches!(
            SessionClient::new(origin, OperationProfile::Web5),
            Err(ClientError::Configuration)
        ));
    }
    let session = SessionClient::new("https://localhost:8443", OperationProfile::Web5).unwrap();
    assert_eq!(session.view().phase, Phase::SignedOut);
    assert_eq!(session.view().generation, 0);
    assert!(matches!(
        session.start(Action::Refresh),
        Err(ClientError::AuthenticationRequired)
    ));
}
