use std::collections::BTreeMap;

use chrono::{SecondsFormat, Utc};
use rcgen::{CertifiedKey, generate_simple_self_signed};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::{JoinHandle, spawn},
    time::timeout,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{self, ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

use super::*;

#[path = "receipt_tls_test.rs"]
mod receipt_tests;
#[path = "sales_tls_test.rs"]
mod sales_tests;

const OLD: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const NEW: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeef";
const EPOCH: &str = "11111111-2222-4333-8444-555555555555";
const PASSWORD: &str = "synthetic-password-not-for-diagnostics";

struct Mock {
    origin: String,
    tasks: mpsc::Receiver<Exchange>,
    server: JoinHandle<()>,
    accept_count: Arc<std::sync::atomic::AtomicUsize>,
}

impl Mock {
    async fn start() -> (Self, SessionClient) {
        Self::with_profile(OperationProfile::Web5).await
    }

    async fn with_profile(profile: OperationProfile) -> (Self, SessionClient) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let origin = format!("https://localhost:{}", address.port());
        let CertifiedKey { cert, signing_key } =
            generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let client = SessionClient::with_builder(
            &origin,
            profile,
            Client::builder()
                .resolve("localhost", address)
                .add_root_certificate(reqwest::Certificate::from_der(cert.der()).unwrap()),
        )
        .unwrap();
        let config =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.der().clone()],
                    PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
                )
                .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let (send, tasks) = mpsc::channel(16);
        let accept_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_count = accept_count.clone();
        let server = spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                server_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let acceptor = acceptor.clone();
                let send = send.clone();
                spawn(async move {
                    let Ok(stream) = acceptor.accept(stream).await else {
                        return;
                    };
                    let mut stream = BufReader::new(stream);
                    let mut start = String::new();
                    if stream.read_line(&mut start).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut headers = BTreeMap::new();
                    loop {
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                        let Some((name, value)) = line.trim_end().split_once(':') else {
                            return;
                        };
                        headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
                    }
                    let count = headers
                        .get("content-length")
                        .and_then(|size| size.parse().ok())
                        .unwrap_or(0);
                    let mut body = vec![0u8; count];
                    if stream.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    let (reply, receive) = oneshot::channel::<String>();
                    if send
                        .send(Exchange {
                            start,
                            headers,
                            body,
                            reply,
                        })
                        .await
                        .is_ok()
                    {
                        if let Ok(reply) = receive.await {
                            let _ = stream.write_all(reply.as_bytes()).await;
                        }
                        let _ = stream.shutdown().await;
                    }
                });
            }
        });
        (
            Self {
                origin,
                tasks,
                server,
                accept_count,
            },
            client,
        )
    }

    async fn next(&mut self, method_and_path: &str) -> Exchange {
        let request = timeout(Duration::from_secs(4), self.tasks.recv())
            .await
            .unwrap_or_else(|_| panic!("missing request for {method_and_path}"))
            .unwrap();
        assert!(
            request
                .start
                .starts_with(&format!("{method_and_path} HTTP/")),
            "wrong request for {method_and_path}"
        );
        assert!(request.headers["host"] == self.origin.trim_start_matches("https://"));
        request
    }

    async fn no_requests(&mut self) {
        assert!(
            timeout(Duration::from_millis(100), self.tasks.recv())
                .await
                .is_err()
        );
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.server.abort();
    }
}

struct Exchange {
    start: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
    reply: oneshot::Sender<String>,
}

impl Exchange {
    fn auth_headers(&self, origin: &str, cookie: Option<&str>) {
        assert!(self.headers["origin"] == origin);
        assert!(self.headers["x-requested-with"] == "XMLHttpRequest");
        assert!(!self.headers.contains_key("authorization"));
        assert!(self.headers.get("cookie").map(String::as_str) == cookie);
    }

    fn bearer(&self, token: &str) {
        assert!(self.headers["authorization"] == format!("Bearer {token}"));
        assert!(!self.headers.contains_key("cookie"));
        assert!(!self.headers.contains_key("x-requested-with"));
    }

    fn respond(self, status: &str, extra_headers: &str, content: &Value) {
        let body = content.to_string();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
            body.len()
        );
        assert!(self.reply.send(response).is_ok());
    }
}

fn auth_action() -> Action {
    Action::Login {
        username: "fixture.writer".to_owned(),
        password: PASSWORD.to_owned(),
    }
}

fn cookie(token: &str) -> String {
    format!("{REFRESH_COOKIE}={token}")
}

fn cookie_header(token: &str, max_age: u64) -> String {
    format!(
        "Set-Cookie: {}; Max-Age={max_age}; Path=/; Secure; HttpOnly; SameSite=Strict\r\n",
        cookie(token)
    )
}

fn me() -> Value {
    json!({"data": {"userId": 42, "username": "fixture.writer", "displayName": "Synthetic User"}})
}

fn ticket(token: &str, expires_in: i64) -> Value {
    let expires = DateTime::<Utc>::from_timestamp(now() + expires_in, 0)
        .unwrap()
        .to_rfc3339_opts(SecondsFormat::Secs, true);
    json!({"data": {"user": me()["data"], "accessToken": token, "expiresAtUtc": expires}})
}

fn context() -> Value {
    json!({"data": {"deploymentEpoch": EPOCH, "actorUserId": 42, "contractVersion": "web5-resolution-v1", "sameKeyResendEnabled": false}})
}

fn error(code: &str) -> Value {
    json!({"error": {"code": code, "message": "Fixture message", "correlationId": "rd02a-fixture", "details": []}})
}

async fn verify_ticket(server: &mut Mock, token: &str) {
    verify_for_profile(server, token, OperationProfile::Web5).await;
}

async fn verify_for_profile(server: &mut Mock, token: &str, profile: OperationProfile) {
    let current_user = server.next("GET /api/v1/auth/me").await;
    current_user.bearer(token);
    current_user.respond("200 OK", "", &me());
    let (route, body) = match profile {
        OperationProfile::Web5 => ("GET /api/v2/operations/context", context()),
        OperationProfile::Web4 => (
            "GET /api/v1/operations/context",
            json!({"data": {
                "deploymentEpoch": EPOCH, "actorUserId": 42, "contractVersion": "web4-v1",
            }}),
        ),
        OperationProfile::LegacyWeb11 => return,
    };
    let deployment = server.next(route).await;
    deployment.bearer(token);
    deployment.respond("200 OK", "", &body);
}

async fn sign_in(client: &SessionClient, server: &mut Mock, expiry: i64) -> SessionView {
    let result = spawn(client.start(auth_action()).unwrap().run());
    let login = server.next("POST /api/v1/auth/login").await;
    login.auth_headers(&server.origin, None);
    let body: Value = serde_json::from_slice(&login.body).unwrap();
    // Compare as a Boolean so an assertion can never print the credential.
    assert!(body["password"].as_str() == Some(PASSWORD));
    login.respond(
        "200 OK",
        &cookie_header(OLD, 60),
        &ticket("mockBearerOne", expiry),
    );
    verify_for_profile(server, "mockBearerOne", client.profile()).await;
    result.await.unwrap().unwrap()
}

#[tokio::test]
async fn recovery_wire_sends_exact_write_then_queries_original_web5_identity() {
    use crate::{
        web4::{FrozenMutation, RecoveryResult, UnknownReason},
        web5,
    };
    use client_core::recovery::{OperationKind, RecoveryProtocol};

    const BODY: &str =
        include_str!("../../../contracts/fixtures/web4-v1/receipt-post-request.json");
    const COMMITTED: &str =
        include_str!("../../../contracts/fixtures/web5-resolution-v1/receipt-post-committed.json");
    let (mut server, client) = Mock::start().await;
    let view = sign_in(&client, &mut server, 300).await;
    let generation = view.generation;
    let (mutation, prepared) = FrozenMutation::new(
        view.scope.unwrap(),
        RecoveryProtocol::Web5,
        OperationKind::ReceiptPost,
        Some(9007199254740993),
        None,
        BODY,
    )
    .unwrap();
    let record = prepared.record().clone();
    let writer = client.clone();
    let sent = spawn(async move {
        mutation
            .dispatch(&prepared.admit(), &writer, generation)
            .await
    });
    let request = server
        .next("POST /api/v1/goods-receipts/9007199254740993/post")
        .await;
    request.bearer("mockBearerOne");
    assert!(request.headers["origin"] == server.origin);
    assert_eq!(
        request.headers["idempotency-key"],
        record.operation_id().to_string()
    );
    assert_eq!(request.headers["x-mydmsvn-deployment-epoch"], EPOCH);
    assert!(
        !request
            .headers
            .contains_key("x-mydmsvn-operation-fingerprint")
    );
    assert_eq!(request.body, BODY.as_bytes());
    drop(request);
    assert_eq!(
        sent.await.unwrap().unwrap_err().delivery,
        Delivery::MaybeSent
    );

    let route = format!(
        "GET /api/v2/operations/{}/resolution",
        record.operation_id()
    );
    let reader = client.clone();
    let held = record.clone();
    let read = spawn(async move { web5::resolve(&reader, generation, &held).await });
    let request = server.next(&route).await;
    request.bearer("mockBearerOne");
    assert!(!request.headers.contains_key("idempotency-key"));
    assert_eq!(request.headers["x-mydmsvn-deployment-epoch"], EPOCH);
    assert_eq!(
        request.headers["x-mydmsvn-operation-fingerprint"],
        record.fingerprint()
    );
    assert!(request.body.is_empty());
    request.respond("404 Not Found", "", &error("Operation.NotObserved"));
    assert!(matches!(
        read.await.unwrap(),
        RecoveryResult::Unknown(UnknownReason::NotObserved)
    ));

    let reader = client.clone();
    let held = record.clone();
    let read = spawn(async move { web5::resolve(&reader, generation, &held).await });
    let request = server.next(&route).await;
    let mut committed: Value = serde_json::from_str(COMMITTED).unwrap();
    committed["data"]["operationId"] = json!(record.operation_id().to_string());
    request.respond("200 OK", "", &committed);
    let RecoveryResult::Committed(proof) = read.await.unwrap() else {
        panic!("expected original outcome");
    };
    assert_eq!(proof.outcome().document_id(), 9007199254740993);
    assert_eq!(proof.into_parts().1.record(), &record);
    server.no_requests().await;
}

#[tokio::test]
async fn web4_profile_queries_status_without_resolution_or_fallback() {
    use crate::web4::{self, FrozenMutation, RecoveryResult, UnknownReason};
    use client_core::recovery::{OperationKind, RecoveryProtocol};

    const BODY: &str =
        include_str!("../../../contracts/fixtures/web4-v1/receipt-post-request.json");
    const STATUS: &str =
        include_str!("../../../contracts/fixtures/web4-v1/receipt-post-status.json");
    let (mut server, client) = Mock::with_profile(OperationProfile::Web4).await;
    let view = sign_in(&client, &mut server, 300).await;
    let generation = view.generation;
    let (_, prepared) = FrozenMutation::new(
        view.scope.unwrap(),
        RecoveryProtocol::Web4,
        OperationKind::ReceiptPost,
        Some(9007199254740993),
        None,
        BODY,
    )
    .unwrap();
    let record = prepared.record().clone();
    assert!(matches!(
        crate::web5::resolve(&client, generation, &record).await,
        RecoveryResult::Unknown(UnknownReason::WrongProfile)
    ));
    let reader = client.clone();
    let held = record.clone();
    let result = spawn(async move { web4::status(&reader, generation, &held).await });
    let request = server
        .next(&format!("GET /api/v1/operations/{}", record.operation_id()))
        .await;
    request.bearer("mockBearerOne");
    assert!(!request.headers.contains_key("idempotency-key"));
    assert_eq!(request.headers["x-mydmsvn-deployment-epoch"], EPOCH);
    assert_eq!(
        request.headers["x-mydmsvn-operation-fingerprint"],
        record.fingerprint()
    );
    let mut status: Value = serde_json::from_str(STATUS).unwrap();
    status["data"]["operationId"] = json!(record.operation_id().to_string());
    request.respond("200 OK", "", &status);
    let RecoveryResult::Committed(resolved) = result.await.unwrap() else {
        panic!("expected exact status commit");
    };
    assert_eq!(resolved.into_parts().1.record(), &record);
    server.no_requests().await;
}

#[tokio::test]
async fn frozen_write_admission_rejects_another_record_scope_or_generation() {
    use crate::web4::FrozenMutation;
    use client_core::recovery::{OperationKind, RecoveryProtocol};

    let (mut server, client) = Mock::start().await;
    let view = sign_in(&client, &mut server, 300).await;
    let scope = view.scope.unwrap();
    let foreign = Scope::from_verified_context(scope.origin(), EPOCH, 43).unwrap();
    let freeze = |scope| {
        FrozenMutation::new(
            scope,
            RecoveryProtocol::Web5,
            OperationKind::ReceiptPost,
            Some(42),
            None,
            r#"{"expectedVersion":"AAAAAAAAAAE="}"#,
        )
        .unwrap()
    };
    let (wrong_record, _) = freeze(scope.clone());
    let (_, other) = freeze(scope.clone());
    let (wrong_scope, prepared_scope) = freeze(foreign);
    let (wrong_generation, prepared_generation) = freeze(scope);

    for (mutation, permit, generation) in [
        (wrong_record, other.admit(), view.generation),
        (wrong_scope, prepared_scope.admit(), view.generation),
        (
            wrong_generation,
            prepared_generation.admit(),
            view.generation + 1,
        ),
    ] {
        let error = mutation
            .dispatch(&permit, &client, generation)
            .await
            .unwrap_err();
        assert_eq!(
            error,
            RequestFailure::new(ClientError::SessionChanged, Delivery::NotSent)
        );
    }
    server.no_requests().await;
}

#[tokio::test]
async fn public_read_methods_refuse_a_write_before_any_refresh_or_wire_io() {
    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 25).await;
    let scope = session.scope.as_ref().unwrap();
    let unsafe_request = || ProtectedRequest {
        method: Method::POST,
        route: "/api/v1/catalog/products",
        body: Some(b"{}".to_vec()),
        headers: HeaderMap::new(),
    };
    let rejected = timeout(
        Duration::from_millis(100),
        client.send_scoped::<Value>(session.generation, scope, unsafe_request()),
    )
    .await
    .expect("public read should reject before refreshing");
    assert_eq!(
        rejected.unwrap_err(),
        RequestFailure::new(ClientError::Validation, Delivery::NotSent)
    );
    let rejected = client
        .send_scoped_list::<Value>(session.generation, scope, unsafe_request())
        .await
        .unwrap_err();
    assert_eq!(
        rejected,
        RequestFailure::new(ClientError::Validation, Delivery::NotSent)
    );
    assert_eq!(client.view().phase, Phase::Active);
    server.no_requests().await;
}

#[tokio::test]
async fn auth_and_bearer_redirects_never_contact_the_destination() {
    let (mut server, client) = Mock::start().await;
    let (mut target, _) = Mock::start().await;
    let action = spawn(client.start(auth_action()).unwrap().run());
    let login = server.next("POST /api/v1/auth/login").await;
    login.auth_headers(&server.origin, None);
    let location = format!("Location: {}/api/v1/auth/login\r\n", target.origin);
    login.respond("307 Temporary Redirect", &location, &json!({}));
    assert_eq!(action.await.unwrap(), Err(ClientError::Redirect));
    assert_eq!(client.view().phase, Phase::SignedOut);

    let view = sign_in(&client, &mut server, 300).await;
    let reader = client.clone();
    let protected = spawn(async move { reader.current_user(view.generation).await });
    let me = server.next("GET /api/v1/auth/me").await;
    me.bearer("mockBearerOne");
    me.respond("302 Found", &location, &json!({}));
    assert_eq!(
        protected.await.unwrap().unwrap_err(),
        RequestFailure::new(ClientError::Redirect, Delivery::Response(302))
    );
    target.no_requests().await;
    assert_eq!(
        target
            .accept_count
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    server.no_requests().await;
}

#[tokio::test]
async fn lost_refresh_requires_login_and_retains_the_verified_local_scope() {
    let (mut server, client) = Mock::start().await;
    let initial = sign_in(&client, &mut server, 300).await;
    let result = spawn(client.start(Action::Refresh).unwrap().run());
    let refresh = server.next("POST /api/v1/auth/refresh").await;
    refresh.auth_headers(&server.origin, Some(&cookie(OLD)));
    assert!(refresh.body.is_empty());
    drop(refresh);
    assert_eq!(result.await.unwrap(), Err(ClientError::Network));
    assert_eq!(client.view().phase, Phase::ReauthenticationRequired);
    assert_eq!(client.view().scope, initial.scope);
    assert_ne!(client.view().generation, initial.generation);
    assert!(matches!(
        client.start(Action::Refresh),
        Err(ClientError::AuthenticationRequired)
    ));
    assert_eq!(
        client
            .current_user(initial.generation)
            .await
            .unwrap_err()
            .delivery,
        Delivery::NotSent
    );
    server.no_requests().await;
    let logout = spawn(client.start(Action::Logout).unwrap().run());
    let revoke = server.next("POST /api/v1/auth/logout").await;
    revoke.auth_headers(&server.origin, Some(&cookie(OLD)));
    revoke.respond("200 OK", &cookie_header("", 0), &json!({"data": {}}));
    assert_eq!(logout.await.unwrap().unwrap().phase, Phase::SignedOut);
}

#[tokio::test]
async fn refresh_arriving_after_logout_cannot_publish_access() {
    let (mut server, client) = Mock::start().await;
    let initial = sign_in(&client, &mut server, 300).await;
    let result = spawn(client.start(Action::Refresh).unwrap().run());
    let refresh = server.next("POST /api/v1/auth/refresh").await;
    refresh.auth_headers(&server.origin, Some(&cookie(OLD)));
    let operation = client.start(Action::Logout).unwrap();
    assert_eq!(client.view().phase, Phase::SigningOut);
    assert!(client.view().scope.is_none());
    let logout = spawn(operation.run());
    refresh.respond(
        "200 OK",
        &cookie_header(NEW, 60),
        &ticket("mockBearerTwo", 300),
    );
    assert_eq!(result.await.unwrap(), Err(ClientError::SessionChanged));
    let revoke = server.next("POST /api/v1/auth/logout").await;
    revoke.auth_headers(&server.origin, Some(&cookie(NEW)));
    revoke.respond("200 OK", &cookie_header("", 0), &json!({"data": {}}));
    assert_eq!(logout.await.unwrap().unwrap().phase, Phase::SignedOut);
    assert_ne!(client.view().generation, initial.generation);
    server.no_requests().await;
}

#[tokio::test]
async fn concurrent_calls_share_refresh_and_sent_401_never_replays_the_write() {
    let (mut server, client) = Mock::start().await;
    let initial = sign_in(&client, &mut server, 25).await;
    let mut readers = Vec::new();
    for _ in 0..2 {
        let client = client.clone();
        readers.push(spawn(async move {
            client.current_user(initial.generation).await
        }));
    }
    let refresh = server.next("POST /api/v1/auth/refresh").await;
    refresh.auth_headers(&server.origin, Some(&cookie(OLD)));
    refresh.respond(
        "200 OK",
        &cookie_header(NEW, 60),
        &ticket("mockBearerTwo", 300),
    );
    verify_ticket(&mut server, "mockBearerTwo").await;
    for _ in 0..2 {
        let read = server.next("GET /api/v1/auth/me").await;
        read.bearer("mockBearerTwo");
        read.respond("200 OK", "", &me());
    }
    for reader in readers {
        assert_eq!(reader.await.unwrap().unwrap().user_id, 42);
    }
    let scope = initial.scope.unwrap();
    let (frozen, prepared) = crate::readback::FrozenReadback::new(
        scope,
        client_core::recovery::ReadbackKind::CatalogCreate(
            client_core::recovery::Catalog::Products,
        ),
        None,
        r#"{"code":"RD-FENCE-EXAMPLE","name":"Fixture product","unit":"ea"}"#,
    )
    .unwrap();
    let writer = client.clone();
    let write = spawn(async move {
        frozen
            .dispatch(
                &prepared.admit(),
                &writer,
                initial.generation,
                crate::dto::decode_success::<Value>,
            )
            .await
    });
    let submission = server.next("POST /api/v1/catalog/products").await;
    submission.bearer("mockBearerTwo");
    assert!(submission.headers["origin"] == server.origin);
    submission.respond("401 Unauthorized", "", &error("Auth.Unauthorized"));
    assert_eq!(
        write.await.unwrap().unwrap_err(),
        RequestFailure::new(ClientError::AuthenticationRequired, Delivery::Response(401))
    );
    assert_eq!(client.view().phase, Phase::ReauthenticationRequired);
    server.no_requests().await;
}

#[tokio::test]
async fn readback_dispatch_sends_only_the_frozen_body_once_without_protocol_headers() {
    use crate::readback::FrozenReadback;
    use client_core::recovery::{Catalog, ReadbackKind};

    const BODY: &str = r#"{"name":"Demo","code":"  RD-FENCE-7  ","unit":"cái"}"#;
    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let generation = session.generation;
    let scope = session.scope.unwrap();
    let kind = ReadbackKind::CatalogCreate(Catalog::Products);
    assert!(
        FrozenReadback::new(scope.clone(), kind, None, r#"{"code":"1","\u0063ode":"2"}"#).is_err()
    );
    let (_, invalid_prepared) = FrozenReadback::new(scope.clone(), kind, None, BODY).unwrap();
    let (mutation, prepared) = FrozenReadback::new(scope, kind, None, BODY).unwrap();
    let record = prepared.record().clone();
    assert_eq!(record.readback_code(), Some("  RD-FENCE-7  "));
    let invalid_permit = invalid_prepared.admit();
    let permit = prepared.admit();
    let invalid = client
        .send_fenced(
            generation,
            &invalid_permit,
            invalid_permit.record(),
            b"{\"code\":\"other\"}".to_vec(),
            crate::dto::decode_success::<Value>,
        )
        .await
        .unwrap_err();
    assert_eq!(
        invalid,
        RequestFailure::new(ClientError::Validation, Delivery::NotSent)
    );
    let writer = client.clone();
    let prior = spawn(async move {
        let result = mutation
            .dispatch(
                &permit,
                &writer,
                generation,
                crate::dto::decode_success::<Value>,
            )
            .await;
        (permit, result)
    });
    let request = server.next("POST /api/v1/catalog/products").await;
    request.bearer("mockBearerOne");
    assert!(request.headers["origin"] == server.origin);
    assert_eq!(request.body, BODY.as_bytes());
    for header in [
        "idempotency-key",
        "x-mydmsvn-deployment-epoch",
        "x-mydmsvn-operation-fingerprint",
    ] {
        assert!(!request.headers.contains_key(header));
    }
    request.respond("200 OK", "", &json!({"data":{"id":7}}));
    let (permit, result) = prior.await.unwrap();
    assert_eq!(result.unwrap()["id"], 7);
    let replay = client
        .send_fenced(
            generation + 1,
            &permit,
            &record,
            BODY.as_bytes().to_vec(),
            crate::dto::decode_success::<Value>,
        )
        .await
        .unwrap_err();
    assert_eq!(
        replay,
        RequestFailure::new(ClientError::Busy, Delivery::MaybeSent)
    );
    server.no_requests().await;
}

#[tokio::test]
async fn product_reads_follow_numbered_paging_lookup_and_exact_permission_keys() {
    use crate::products;

    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let generation = session.generation;
    let scope = session.scope.unwrap();
    let task = {
        let client = client.clone();
        let scope = scope.clone();
        spawn(async move {
            products::list(&client, generation, &scope, Some("trà + &"), 3, 20, true).await
        })
    };
    let request = server.next(
        "GET /api/v1/catalog/products?search=tr%C3%A0+%2B+%26&pageNumber=3&pageSize=20&includeInactive=true",
    ).await;
    request.bearer("mockBearerOne");
    assert!(request.body.is_empty());
    request.respond(
        "200 OK",
        "",
        &json!({"data":{
            "items":[{"id":7,"code":"P1","name":"Trà","unit":"kg","isActive":false}],
            "pageNumber":3,"pageSize":20,"totalCount":9007199254740993_i64
        }}),
    );
    let page = task.await.unwrap().unwrap();
    assert_eq!(page.total_count, 9007199254740993_i64);
    assert!(!page.items[0].is_active);

    let task = {
        let client = client.clone();
        let scope = scope.clone();
        spawn(async move { products::lookup(&client, generation, &scope, None, 5).await })
    };
    let request = server
        .next("GET /api/v1/catalog/products/lookup?limit=5")
        .await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":[
            {"id":7,"code":"P1","name":"Trà","isActive":true},
            {"id":8,"code":"P2","name":"Trà","isActive":true}
        ]}),
    );
    let rows = task.await.unwrap().unwrap();
    assert_eq!(rows[0].name, rows[1].name);
    assert_ne!(rows[0].id, rows[1].id);

    let task = spawn(async move { products::permissions(&client, generation, &scope).await });
    let request = server
        .next("GET /api/v1/security/permissions/check?key=Catalog.Products.Read")
        .await;
    request.bearer("mockBearerOne");
    request.respond(
        "200 OK",
        "",
        &json!({"data":{"permissionKey":"Catalog.Products.Read","isAllowed":true}}),
    );
    let request = server
        .next("GET /api/v1/security/permissions/check?key=Catalog.Products.Write")
        .await;
    request.bearer("mockBearerOne");
    request.respond(
        "200 OK",
        "",
        &json!({"data":{"permissionKey":"Catalog.Products.Write","isAllowed":false}}),
    );
    let permissions = task.await.unwrap().unwrap();
    assert!(permissions.read);
    assert!(!permissions.write);
    server.no_requests().await;
}

#[tokio::test]
async fn product_reads_reject_another_page_id_or_permission() {
    use crate::products;

    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let generation = session.generation;
    let scope = session.scope.unwrap();
    let error = products::list(
        &client,
        generation,
        &scope,
        Some("bad\0search"),
        1,
        25,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.delivery, Delivery::NotSent);
    let error = products::lookup(&client, generation, &scope, None, 201)
        .await
        .unwrap_err();
    assert_eq!(error.delivery, Delivery::NotSent);

    let task = {
        let client = client.clone();
        let scope = scope.clone();
        spawn(async move { products::list(&client, generation, &scope, None, 2, 25, false).await })
    };
    let request = server
        .next("GET /api/v1/catalog/products?pageNumber=2&pageSize=25&includeInactive=false")
        .await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":{"items":[],"pageNumber":1,"pageSize":25,"totalCount":0}}),
    );
    assert_eq!(
        task.await.unwrap().unwrap_err().error,
        ClientError::Protocol
    );

    let task = {
        let client = client.clone();
        let scope = scope.clone();
        spawn(async move { products::get(&client, generation, &scope, 7).await })
    };
    let request = server.next("GET /api/v1/catalog/products/7").await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":{"id":8,"code":"P1","name":"Trà","unit":"kg","isActive":true}}),
    );
    assert_eq!(
        task.await.unwrap().unwrap_err().error,
        ClientError::Protocol
    );

    let task = spawn(async move { products::permissions(&client, generation, &scope).await });
    let request = server
        .next("GET /api/v1/security/permissions/check?key=Catalog.Products.Read")
        .await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":{"permissionKey":"Catalog.Products.Write","isAllowed":true}}),
    );
    assert_eq!(
        task.await.unwrap().unwrap_err().error,
        ClientError::Protocol
    );
    server.no_requests().await;
}

#[tokio::test]
async fn product_writes_use_permitted_routes_and_close_allowlists() {
    use crate::{
        dto::ProductSaveRequest,
        products::{FrozenProductMutation, ProductMutation, ProductMutationAck},
    };

    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let generation = session.generation;
    let scope = session.scope.unwrap();
    let form = || ProductSaveRequest {
        code: "P1".into(),
        name: "Trà".into(),
        unit: "kg".into(),
    };
    let saved = json!({"data":{"id":7,"code":"P1","name":"Trà","unit":"kg","isActive":true}});
    for (mutation, route, body) in [
        (
            ProductMutation::Create(form()),
            "POST /api/v1/catalog/products",
            json!({"code":"P1","name":"Trà","unit":"kg"}),
        ),
        (
            ProductMutation::Update {
                id: 7,
                body: form(),
            },
            "PUT /api/v1/catalog/products/7",
            json!({"code":"P1","name":"Trà","unit":"kg"}),
        ),
        (
            ProductMutation::SetActive {
                id: 7,
                is_active: false,
            },
            "PUT /api/v1/catalog/products/7/active",
            json!({"isActive":false}),
        ),
    ] {
        let (frozen, prepared) = FrozenProductMutation::new(scope.clone(), mutation).unwrap();
        let sender = client.clone();
        let task = spawn(async move {
            frozen
                .dispatch(&prepared.admit(), &sender, generation)
                .await
        });
        let request = server.next(route).await;
        request.bearer("mockBearerOne");
        assert!(request.headers["origin"] == server.origin);
        assert!(!request.headers.contains_key("idempotency-key"));
        assert_eq!(
            serde_json::from_slice::<Value>(&request.body).unwrap(),
            body
        );
        let active = route.ends_with("/active");
        let empty = json!({"data":{}});
        request.respond("200 OK", "", if active { &empty } else { &saved });
        let ack = task.await.unwrap().unwrap();
        if active {
            assert_eq!(ack, ProductMutationAck::ActiveChanged);
        } else {
            assert!(matches!(ack, ProductMutationAck::Saved(product) if product.id.get() == 7));
        }
    }

    let (frozen, prepared) = FrozenProductMutation::new(
        scope,
        ProductMutation::Update {
            id: 7,
            body: form(),
        },
    )
    .unwrap();
    let task = spawn(async move {
        frozen
            .dispatch(&prepared.admit(), &client, generation)
            .await
    });
    let request = server.next("PUT /api/v1/catalog/products/7").await;
    let mut different = saved;
    different["data"]["id"] = json!(8);
    request.respond("200 OK", "", &different);
    assert_eq!(
        task.await.unwrap().unwrap_err(),
        RequestFailure::new(ClientError::Protocol, Delivery::Response(200))
    );
    server.no_requests().await;
}

#[tokio::test]
async fn product_field_failures_retain_only_bounded_host_codes_and_names() {
    use crate::{
        dto::ProductSaveRequest,
        products::{FrozenProductMutation, ProductFieldError, ProductMutation},
    };

    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let generation = session.generation;
    let scope = session.scope.unwrap();
    let form = || ProductSaveRequest {
        code: "P1".into(),
        name: "Trà".into(),
        unit: "kg".into(),
    };
    let send = || {
        let (frozen, prepared) =
            FrozenProductMutation::new(scope.clone(), ProductMutation::Create(form())).unwrap();
        let client = client.clone();
        spawn(async move {
            frozen
                .dispatch(&prepared.admit(), &client, generation)
                .await
        })
    };
    let task = send();
    let request = server.next("POST /api/v1/catalog/products").await;
    request.respond("400 Bad Request", "", &json!({"error":{
        "code":"ValidationError","message":PASSWORD,"correlationId":"product-fixture","details":[
            {"code":"Validation.Required","message":PASSWORD,"field":"name"},
            {"code":"Validation.MaximumLength","message":PASSWORD,"field":"unit"},
            {"code":"Unexpected.Secret","message":PASSWORD,"field":"code"},
            {"code":"Validation.Required","message":PASSWORD,"field":"password"}
        ]
    }}));
    let failure = task.await.unwrap().unwrap_err();
    assert_eq!(failure.delivery, Delivery::Response(400));
    let fields = failure.product_fields();
    assert_eq!(fields.name, Some(ProductFieldError::Required));
    assert_eq!(fields.unit, Some(ProductFieldError::MaximumLength));
    assert_eq!(fields.code, None);
    assert!(!format!("{failure:?} {failure}").contains(PASSWORD));

    let task = send();
    let request = server.next("POST /api/v1/catalog/products").await;
    request.respond(
        "409 Conflict",
        "",
        &json!({"error":{
            "code":"Product.DuplicateCode","message":PASSWORD,
            "details":[{"code":"Product.DuplicateCode","field":"code","message":PASSWORD}]
        }}),
    );
    let failure = task.await.unwrap().unwrap_err();
    assert_eq!(failure.delivery, Delivery::Response(409));
    assert_eq!(failure.host_code(), Some("Product.DuplicateCode"));
    assert_eq!(
        failure.product_fields().code,
        Some(ProductFieldError::Duplicate)
    );
    assert!(!format!("{failure:?} {failure}").contains(PASSWORD));
    server.no_requests().await;
}

#[tokio::test]
async fn warehouse_and_customer_reads_use_distinct_exact_resources_and_permissions() {
    use crate::catalog::{customers, warehouses};

    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let generation = session.generation;
    let scope = session.scope.unwrap();
    let one = client.clone();
    let warehouse_scope = scope.clone();
    let warehouse =
        spawn(async move { warehouses::get(&one, generation, &warehouse_scope, 7).await });
    let delayed = server.next("GET /api/v1/catalog/warehouses/7").await;
    delayed.bearer("mockBearerOne");
    let two = client.clone();
    let customer_scope = scope.clone();
    let customer = spawn(async move { customers::get(&two, generation, &customer_scope, 7).await });
    let request = server.next("GET /api/v1/catalog/customers/7").await;
    request.bearer("mockBearerOne");
    request.respond("200 OK", "", &json!({"data":{
        "id":7,"code":"C7","name":"Khách","address":null,"phone":"123","taxCode":"TX","isActive":true
    }}));
    delayed.respond(
        "200 OK",
        "",
        &json!({"data":{
            "id":7,"code":"W7","name":"Kho","address":"Phố 1","isActive":true
        }}),
    );
    assert_eq!(
        customer.await.unwrap().unwrap().tax_code.as_deref(),
        Some("TX")
    );
    assert_eq!(
        warehouse.await.unwrap().unwrap().address.as_deref(),
        Some("Phố 1")
    );

    let reader = client.clone();
    let current_scope = scope.clone();
    let list = spawn(async move {
        warehouses::list(
            &reader,
            generation,
            &current_scope,
            Some("Kho +"),
            2,
            3,
            false,
        )
        .await
    });
    let request = server.next("GET /api/v1/catalog/warehouses?search=Kho+%2B&pageNumber=2&pageSize=3&includeInactive=false").await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":{"items":[],"pageNumber":2,"pageSize":3,"totalCount":4}}),
    );
    assert_eq!(list.await.unwrap().unwrap().total_count, 4);

    let reader = client.clone();
    let current_scope = scope.clone();
    let lookup =
        spawn(
            async move { customers::lookup(&reader, generation, &current_scope, None, 25).await },
        );
    let request = server
        .next("GET /api/v1/catalog/customers/lookup?limit=25")
        .await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":[{"id":7,"code":"C7","name":"Khách","isActive":true}]}),
    );
    assert_eq!(lookup.await.unwrap().unwrap()[0].id.get(), 7);

    let reader = client.clone();
    let current_scope = scope.clone();
    let warehouse =
        spawn(async move { warehouses::permissions(&reader, generation, &current_scope).await });
    for key in ["Catalog.Warehouses.Read", "Catalog.Warehouses.Write"] {
        let request = server
            .next(&format!("GET /api/v1/security/permissions/check?key={key}"))
            .await;
        request.respond(
            "200 OK",
            "",
            &json!({"data":{"permissionKey":key,"isAllowed":true}}),
        );
    }
    assert!(warehouse.await.unwrap().unwrap().write);

    let customer = spawn(async move { customers::permissions(&client, generation, &scope).await });
    let request = server
        .next("GET /api/v1/security/permissions/check?key=Catalog.Customers.Read")
        .await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":{"permissionKey":"Catalog.Customers.Read","isAllowed":true}}),
    );
    let request = server
        .next("GET /api/v1/security/permissions/check?key=Catalog.Customers.Write")
        .await;
    request.respond(
        "200 OK",
        "",
        &json!({"data":{"permissionKey":"Catalog.Warehouses.Write","isAllowed":true}}),
    );
    assert_eq!(
        customer.await.unwrap().unwrap_err().error,
        ClientError::Protocol
    );
    server.no_requests().await;
}

#[tokio::test]
async fn warehouse_and_customer_writes_are_fenced_and_keep_distinct_allowlists() {
    use crate::catalog::{
        CatalogMutationAck, CustomerMutation, CustomerSaveRequest, FrozenCustomerMutation,
        FrozenWarehouseMutation, WarehouseMutation, WarehouseSaveRequest,
    };

    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let generation = session.generation;
    let scope = session.scope.unwrap();
    let warehouse = WarehouseSaveRequest {
        code: "  W7  ".into(),
        name: "Kho".into(),
        address: Some("Đường 1".into()),
    };
    let (frozen, prepared) =
        FrozenWarehouseMutation::new(scope.clone(), WarehouseMutation::Create(warehouse)).unwrap();
    assert_eq!(prepared.record().readback_code(), Some("  W7  "));
    let writer = client.clone();
    let sent = spawn(async move {
        frozen
            .dispatch(&prepared.admit(), &writer, generation)
            .await
    });
    let request = server.next("POST /api/v1/catalog/warehouses").await;
    check_catalog_mutation(
        &server.origin,
        &request,
        json!({"code":"  W7  ","name":"Kho","address":"Đường 1"}),
    );
    request.respond(
        "200 OK",
        "",
        &json!({"data":{
            "id":7,"code":"  W7  ","name":"Kho","address":"Đường 1","isActive":true
        }}),
    );
    assert!(
        matches!(sent.await.unwrap().unwrap(), CatalogMutationAck::Saved(row) if row.id.get() == 7)
    );

    let customer = CustomerSaveRequest {
        code: "C7".into(),
        name: "Khách".into(),
        address: None,
        phone: Some("123".into()),
        tax_code: Some("TX7".into()),
    };
    let (frozen, prepared) = FrozenCustomerMutation::new(
        scope.clone(),
        CustomerMutation::Update {
            id: 7,
            body: customer,
        },
    )
    .unwrap();
    let writer = client.clone();
    let sent = spawn(async move {
        frozen
            .dispatch(&prepared.admit(), &writer, generation)
            .await
    });
    let request = server.next("PUT /api/v1/catalog/customers/7").await;
    check_catalog_mutation(
        &server.origin,
        &request,
        json!({"code":"C7","name":"Khách","phone":"123","taxCode":"TX7"}),
    );
    request.respond(
        "200 OK",
        "",
        &json!({"data":{
            "id":7,"code":"C7","name":"Khách","phone":"123","taxCode":"TX7","isActive":false
        }}),
    );
    assert!(
        matches!(sent.await.unwrap().unwrap(), CatalogMutationAck::Saved(row) if !row.is_active)
    );

    let (frozen, prepared) = FrozenWarehouseMutation::new(
        scope.clone(),
        WarehouseMutation::SetActive {
            id: 7,
            is_active: false,
        },
    )
    .unwrap();
    let writer = client.clone();
    let sent = spawn(async move {
        frozen
            .dispatch(&prepared.admit(), &writer, generation)
            .await
    });
    let request = server.next("PUT /api/v1/catalog/warehouses/7/active").await;
    check_catalog_mutation(&server.origin, &request, json!({"isActive":false}));
    request.respond("200 OK", "", &json!({"data":{}}));
    assert_eq!(
        sent.await.unwrap().unwrap(),
        CatalogMutationAck::ActiveChanged
    );

    let (frozen, prepared) = FrozenCustomerMutation::new(
        scope,
        CustomerMutation::SetActive {
            id: 7,
            is_active: true,
        },
    )
    .unwrap();
    let sent = spawn(async move {
        frozen
            .dispatch(&prepared.admit(), &client, generation)
            .await
    });
    let request = server.next("PUT /api/v1/catalog/customers/7/active").await;
    check_catalog_mutation(&server.origin, &request, json!({"isActive":true}));
    request.respond("200 OK", "", &json!({"data":{"isActive":true}}));
    assert_eq!(
        sent.await.unwrap().unwrap_err().delivery,
        Delivery::Response(200)
    );
    server.no_requests().await;
}

fn check_catalog_mutation(origin: &str, request: &Exchange, body: Value) {
    request.bearer("mockBearerOne");
    assert!(request.headers["origin"] == origin);
    assert!(!request.headers.contains_key("idempotency-key"));
    assert!(!request.headers.contains_key("x-mydmsvn-deployment-epoch"));
    assert_eq!(
        serde_json::from_slice::<Value>(&request.body).unwrap(),
        body
    );
}

#[tokio::test]
async fn customer_field_errors_expose_only_recognized_catalog_metadata() {
    use crate::catalog::{CatalogFieldError, CustomerMutation, FrozenCustomerMutation};

    let (mut server, client) = Mock::start().await;
    let session = sign_in(&client, &mut server, 300).await;
    let (frozen, prepared) = FrozenCustomerMutation::new(
        session.scope.unwrap(),
        CustomerMutation::SetActive {
            id: 7,
            is_active: false,
        },
    )
    .unwrap();
    let sent = spawn(async move {
        frozen
            .dispatch(&prepared.admit(), &client, session.generation)
            .await
    });
    let request = server.next("PUT /api/v1/catalog/customers/7/active").await;
    request.respond(
        "400 Bad Request",
        "",
        &json!({"error":{
            "code":"ValidationError","message":PASSWORD,"details":[
                {"code":"Validation.MaximumLength","message":PASSWORD,"field":"address"},
                {"code":"Validation.InvalidValue","message":PASSWORD,"field":"phone"},
                {"code":"Validation.MaximumLength","message":PASSWORD,"field":"taxCode"},
                {"code":"Validation.InvalidValue","message":PASSWORD,"field":"secret"}
            ]
        }}),
    );
    let failure = sent.await.unwrap().unwrap_err();
    let fields = failure.catalog_fields();
    assert_eq!(fields.address, Some(CatalogFieldError::MaximumLength));
    assert_eq!(fields.phone, Some(CatalogFieldError::InvalidValue));
    assert_eq!(fields.tax_code, Some(CatalogFieldError::MaximumLength));
    assert!(!format!("{failure:?} {failure}").contains(PASSWORD));
    server.no_requests().await;
}

#[tokio::test]
async fn failed_web5_context_never_falls_back_and_unscoped_test_probes_are_rejected() {
    let (mut server, client) = Mock::start().await;
    let action = spawn(client.start(auth_action()).unwrap().run());
    let login = server.next("POST /api/v1/auth/login").await;
    login.respond(
        "200 OK",
        &cookie_header(OLD, 60),
        &ticket("mockBearerOne", 300),
    );
    let current_user = server.next("GET /api/v1/auth/me").await;
    current_user.respond("200 OK", "", &me());
    let deployment = server.next("GET /api/v2/operations/context").await;
    deployment.respond("404 Not Found", "", &error("NotFound"));
    assert_eq!(action.await.unwrap(), Err(ClientError::Http(404)));
    assert_eq!(client.profile(), OperationProfile::Web5);
    assert!(client.view().scope.is_none());
    server.no_requests().await;
}

#[tokio::test]
async fn delayed_401_cannot_expire_a_rotated_access_token() {
    let (mut server, client) = Mock::start().await;
    let initial = sign_in(&client, &mut server, 300).await;
    let generation = initial.generation;
    let reader = client.clone();
    let read = spawn(async move { reader.current_user(generation).await });
    let delayed = server.next("GET /api/v1/auth/me").await;
    delayed.bearer("mockBearerOne");

    let result = spawn(client.start(Action::Refresh).unwrap().run());
    let refresh = server.next("POST /api/v1/auth/refresh").await;
    refresh.respond(
        "200 OK",
        &cookie_header(NEW, 60),
        &ticket("mockBearerTwo", 300),
    );
    verify_ticket(&mut server, "mockBearerTwo").await;
    assert_eq!(result.await.unwrap().unwrap().phase, Phase::Active);

    delayed.respond("401 Unauthorized", "", &error("Auth.Unauthorized"));
    assert_eq!(
        read.await.unwrap().unwrap_err(),
        RequestFailure::new(ClientError::SessionChanged, Delivery::Response(401))
    );
    assert_eq!(client.view().generation, generation);
    assert_eq!(client.view().phase, Phase::Active);
    server.no_requests().await;
}

#[tokio::test]
async fn protected_reads_validate_scope_and_discard_results_after_logout() {
    let (mut server, client) = Mock::start().await;
    let initial = sign_in(&client, &mut server, 300).await;
    let generation = initial.generation;
    let scope = initial.scope.unwrap();
    let foreign = Scope::from_verified_context(scope.origin(), EPOCH, 43).unwrap();
    let request = ProtectedRequest::get("/api/v1/catalog/products/lookup?limit=1");
    let denied = client
        .send_scoped_list::<Value>(generation, &foreign, request)
        .await
        .unwrap_err();
    assert_eq!(
        denied,
        RequestFailure::new(ClientError::SessionChanged, Delivery::NotSent)
    );
    let reader = client.clone();
    let read = spawn(async move {
        reader
            .send_scoped_list::<Value>(
                generation,
                &scope,
                ProtectedRequest::get("/api/v1/catalog/products/lookup?limit=1"),
            )
            .await
    });
    let exchange = server
        .next("GET /api/v1/catalog/products/lookup?limit=1")
        .await;
    exchange.bearer("mockBearerOne");
    exchange.respond("200 OK", "", &json!({"data": [{"id": 7}]}));
    assert_eq!(read.await.unwrap().unwrap(), vec![json!({"id": 7})]);
    let reader = client.clone();
    let read = spawn(async move { reader.current_user(generation).await });
    let exchange = server.next("GET /api/v1/auth/me").await;
    let logout = spawn(client.start(Action::Logout).unwrap().run());
    exchange.respond("200 OK", "", &me());
    assert_eq!(
        read.await.unwrap().unwrap_err(),
        RequestFailure::new(ClientError::SessionChanged, Delivery::Response(200))
    );
    let revoke = server.next("POST /api/v1/auth/logout").await;
    revoke.respond("200 OK", &cookie_header("", 0), &json!({"data":{}}));
    logout.await.unwrap().unwrap();
    server.no_requests().await;
}

#[tokio::test]
async fn a_repeated_or_non_host_only_refresh_cookie_is_rejected() {
    let (mut server, client) = Mock::start().await;
    let login = spawn(client.start(auth_action()).unwrap().run());
    let exchange = server.next("POST /api/v1/auth/login").await;
    let bad_cookie = cookie_header(OLD, 300).replace("Path=/;", "Domain=localhost; Path=/;");
    exchange.respond("200 OK", &bad_cookie, &ticket("mockBearerOne", 300));
    assert_eq!(login.await.unwrap(), Err(ClientError::Protocol));
    assert_eq!(client.view().phase, Phase::SignedOut);

    let initial = sign_in(&client, &mut server, 300).await;
    let refresh = spawn(client.start(Action::Refresh).unwrap().run());
    let exchange = server.next("POST /api/v1/auth/refresh").await;
    exchange.auth_headers(&server.origin, Some(&cookie(OLD)));
    exchange.respond(
        "200 OK",
        &cookie_header(OLD, 60),
        &ticket("mockBearerTwo", 300),
    );
    assert_eq!(refresh.await.unwrap(), Err(ClientError::Protocol));
    assert_eq!(client.view().phase, Phase::ReauthenticationRequired);
    assert_eq!(client.view().scope, initial.scope);
    server.no_requests().await;
}
