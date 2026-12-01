use super::*;
use serde_json::Value;

fn setting(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("missing live fixture setting {name}"))
}

fn login(username_var: &str, password_var: &str) -> Action {
    Action::Login {
        username: setting(username_var),
        password: setting(password_var),
    }
}

#[tokio::test]
#[ignore = "requires the isolated loopback RD live Host/SQL fixture"]
async fn live_host_sql_login_rotation_logout_and_current_permissions() {
    let origin = setting("RD_LIVE_ORIGIN");
    let address = url::Url::parse(&origin).expect("fixture origin");
    assert_eq!(
        address.host_str(),
        Some("localhost"),
        "only the isolated fixture is allowed"
    );
    assert!(
        address.port().is_some(),
        "fixture uses an assigned loopback port"
    );
    assert_eq!(
        OperationProfile::from_str(&setting("RD_LIVE_OPERATION_MODE")),
        Ok(OperationProfile::Web5)
    );

    let client =
        SessionClient::new(&origin, OperationProfile::Web5).expect("trusted HTTPS fixture");
    let initial = client
        .start(login("RD_LIVE_USERNAME", "RD_LIVE_PASSWORD"))
        .unwrap()
        .run()
        .await
        .unwrap();
    assert_eq!(initial.phase, Phase::Active);
    let scope = initial.scope.as_ref().expect("verified deployment context");
    let user = client.current_user(initial.generation).await.unwrap();
    assert_eq!(user.user_id, scope.actor());
    let capability = client
        .capabilities(initial.generation, CapabilityFeature::GoodsReceipts)
        .await
        .unwrap();
    assert!(capability.read);
    assert_eq!(capability.write, Some(true));
    assert_eq!(capability.post, Some(true));
    client
        .send_scoped::<Value>(
            initial.generation,
            scope,
            ProtectedRequest::get("/api/v1/goods-receipts?pageNumber=1&pageSize=1"),
        )
        .await
        .unwrap();

    let predecessor = client
        .inner
        .cookie
        .lock()
        .await
        .revoke
        .clone()
        .expect("initial cookie");
    let refreshed = client.start(Action::Refresh).unwrap().run().await.unwrap();
    let successor = client
        .inner
        .cookie
        .lock()
        .await
        .revoke
        .clone()
        .expect("rotated cookie");
    // Compare without allowing a failing assertion to print either secret.
    assert!(predecessor != successor);
    assert_eq!(initial.generation, refreshed.generation);
    assert_eq!(refreshed.scope.as_ref(), Some(scope));
    assert_eq!(
        client
            .current_user(refreshed.generation)
            .await
            .unwrap()
            .user_id,
        user.user_id
    );
    let revoked_access = client
        .state()
        .access
        .as_ref()
        .expect("refreshed bearer")
        .clone();

    let logout = client.start(Action::Logout).unwrap();
    assert_eq!(client.view().phase, Phase::SigningOut);
    assert_eq!(
        client.current_user(initial.generation).await.unwrap_err(),
        RequestFailure::new(ClientError::SessionChanged, Delivery::NotSent)
    );
    assert_eq!(logout.run().await.unwrap().phase, Phase::SignedOut);
    assert_eq!(
        client
            .probe::<CurrentUser>(ME, &revoked_access)
            .await
            .unwrap_err(),
        ClientError::AuthenticationRequired
    );
    let revoked_refresh = client
        .auth_post(REFRESH, Some(successor), None)
        .await
        .expect("revocation reply");
    assert_eq!(revoked_refresh.status, 401);

    let denied = client
        .start(login("RD_LIVE_DENIED_USERNAME", "RD_LIVE_DENIED_PASSWORD"))
        .unwrap()
        .run()
        .await
        .unwrap();
    let denied_scope = denied.scope.as_ref().expect("verified denied actor scope");
    assert_ne!(denied_scope.actor(), scope.actor());
    assert_eq!(denied_scope.deployment_epoch(), scope.deployment_epoch());
    let capability = client
        .capabilities(denied.generation, CapabilityFeature::GoodsReceipts)
        .await
        .unwrap();
    assert!(!capability.read);
    assert_eq!(capability.write, Some(false));
    assert_eq!(capability.post, Some(false));
    let permission_error = client
        .send_scoped::<Value>(
            denied.generation,
            denied_scope,
            ProtectedRequest::get("/api/v1/goods-receipts?pageNumber=1&pageSize=1"),
        )
        .await
        .unwrap_err();
    assert_eq!(permission_error.error, ClientError::Forbidden);
    assert_eq!(permission_error.delivery, Delivery::Response(403));
    assert_eq!(permission_error.host_code(), Some("Auth.Forbidden"));
    client.start(Action::Logout).unwrap().run().await.unwrap();
}
