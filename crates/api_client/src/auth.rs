use std::{
    str::FromStr,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use chrono::DateTime;
use client_core::{
    drafts::Scope,
    recovery::{DispatchPermit, PendingKind, PendingWrite, RecoveryProtocol},
};
use reqwest::{
    Client, ClientBuilder,
    header::{self, HeaderValue},
};
use serde::{Deserialize, de::DeserializeOwned};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::{
    dto::{
        Authenticated, Capabilities, CurrentUser, LoginRequest, Logout, PositiveInt32,
        decode_object,
    },
    readback,
    transport::{Credentials, Delivery, HeaderMap, Method, Reply, RequestFailure, Transport},
    web4,
};

pub use crate::transport::ClientError;
pub use client_core::session::{Phase, SessionUser, SessionView};

const LOGIN: &str = "/api/v1/auth/login";
const REFRESH: &str = "/api/v1/auth/refresh";
const LOGOUT: &str = "/api/v1/auth/logout";
const ME: &str = "/api/v1/auth/me";
const REFRESH_COOKIE: &str = "__Host-mydmsvn-rt";
const REFRESH_WINDOW_SECONDS: i64 = 30;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationProfile {
    LegacyWeb11,
    Web4,
    Web5,
}

impl FromStr for OperationProfile {
    type Err = ClientError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "legacy-web11" => Ok(Self::LegacyWeb11),
            "web4" => Ok(Self::Web4),
            "web5" => Ok(Self::Web5),
            _ => Err(ClientError::Configuration),
        }
    }
}

pub enum Action {
    Login { username: String, password: String },
    Refresh,
    Logout,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapabilityFeature {
    Sales,
    GoodsReceipts,
    InventoryBalances,
    InventoryStockCard,
}

pub struct ProtectedRequest<'a> {
    pub method: Method,
    pub route: &'a str,
    pub body: Option<Vec<u8>>,
    pub headers: HeaderMap,
}

impl<'a> ProtectedRequest<'a> {
    pub fn get(route: &'a str) -> Self {
        Self {
            method: Method::GET,
            route,
            body: None,
            headers: HeaderMap::new(),
        }
    }
}

impl CapabilityFeature {
    fn route(self) -> &'static str {
        match self {
            Self::Sales => "/api/v1/auth/capabilities?feature=sales",
            Self::GoodsReceipts => "/api/v1/auth/capabilities?feature=goods-receipts",
            Self::InventoryBalances => "/api/v1/auth/capabilities?feature=inventory-balances",
            Self::InventoryStockCard => "/api/v1/auth/capabilities?feature=inventory-stock-card",
        }
    }
}

#[derive(Clone)]
pub struct SessionClient {
    inner: Arc<Inner>,
}

struct Inner {
    transport: Transport,
    profile: OperationProfile,
    state: Mutex<State>,
    // Only an auth operation holding this gate can read or replace the refresh
    // cookie. The separate state lock invalidates public access immediately.
    cookie: AsyncMutex<CookieState>,
}

#[derive(Default)]
struct CookieState {
    refresh: Option<RefreshCookie>,
    // Rotation can commit before a response. The original token can revoke
    // its family in the pinned Host, but must never be used to rotate again.
    revoke: Option<HeaderValue>,
}

struct RefreshCookie {
    header: HeaderValue,
    expires: Instant,
}

#[derive(Default)]
struct State {
    view: SessionView,
    access: Option<Access>,
}

#[derive(Clone)]
struct Access {
    header: HeaderValue,
    expires: i64,
}

impl SessionClient {
    pub fn new(origin: &str, profile: OperationProfile) -> Result<Self, ClientError> {
        Self::with_builder(origin, profile, Client::builder())
    }

    fn with_builder(
        origin: &str,
        profile: OperationProfile,
        builder: ClientBuilder,
    ) -> Result<Self, ClientError> {
        Ok(Self {
            inner: Arc::new(Inner {
                transport: Transport::new(origin, builder)?,
                profile,
                state: Mutex::new(State::default()),
                cookie: AsyncMutex::new(CookieState::default()),
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().expect("session state lock")
    }

    pub fn view(&self) -> SessionView {
        self.state().view.clone()
    }

    pub fn profile(&self) -> OperationProfile {
        self.inner.profile
    }

    pub fn start(&self, action: Action) -> Result<Operation, ClientError> {
        let mut state = self.state();
        let phase = match (&action, state.view.phase) {
            (Action::Login { .. }, Phase::SignedOut | Phase::ReauthenticationRequired) => {
                state.view.generation += 1;
                Phase::SigningIn
            }
            (Action::Refresh, Phase::Active) => Phase::Refreshing,
            (Action::Refresh, Phase::SignedOut | Phase::ReauthenticationRequired) => {
                return Err(ClientError::AuthenticationRequired);
            }
            (Action::Logout, Phase::SigningOut | Phase::SignedOut) => {
                return Err(ClientError::Busy);
            }
            (Action::Logout, _) => {
                state.view.generation += 1;
                state.view.user = None;
                state.view.scope = None;
                state.access = None;
                Phase::SigningOut
            }
            _ => return Err(ClientError::Busy),
        };
        state.view.phase = phase;
        Ok(Operation {
            client: self.clone(),
            action: Some(action),
            guard: PhaseGuard {
                client: self.clone(),
                generation: state.view.generation,
                phase,
            },
        })
    }

    pub async fn current_user(&self, generation: u64) -> Result<SessionUser, RequestFailure> {
        self.bearer(generation, None, ProtectedRequest::get(ME), |reply| {
            reply.object::<CurrentUser>()
        })
        .await
        .map(session_user)
    }

    pub async fn capabilities(
        &self,
        generation: u64,
        feature: CapabilityFeature,
    ) -> Result<Capabilities, RequestFailure> {
        self.bearer(
            generation,
            None,
            ProtectedRequest::get(feature.route()),
            Reply::object,
        )
        .await
    }

    /// Read in the supplied authenticated generation and deployment scope.
    /// Mutations must pass through a frozen, durably reserved intent.
    pub async fn send_scoped<T: DeserializeOwned>(
        &self,
        generation: u64,
        scope: &Scope,
        request: ProtectedRequest<'_>,
    ) -> Result<T, RequestFailure> {
        require_read(&request)?;
        self.bearer(generation, Some(scope), request, Reply::object)
            .await
    }

    pub async fn send_scoped_list<T: DeserializeOwned>(
        &self,
        generation: u64,
        scope: &Scope,
        request: ProtectedRequest<'_>,
    ) -> Result<Vec<T>, RequestFailure> {
        require_read(&request)?;
        self.bearer(generation, Some(scope), request, Reply::list)
            .await
    }

    pub(crate) async fn send_scoped_decode<T>(
        &self,
        generation: u64,
        scope: &Scope,
        request: ProtectedRequest<'_>,
        decode: impl FnOnce(&str) -> serde_json::Result<T>,
    ) -> Result<T, RequestFailure> {
        require_read(&request)?;
        self.bearer(generation, Some(scope), request, |reply| {
            reply.decode(decode)
        })
        .await
    }

    pub(crate) async fn send_fenced<T>(
        &self,
        generation: u64,
        permit: &DispatchPermit,
        record: &PendingWrite,
        body: Vec<u8>,
        decode: impl FnOnce(&str) -> serde_json::Result<T>,
    ) -> Result<T, RequestFailure> {
        let not_sent = |error| RequestFailure::new(error, Delivery::NotSent);
        if !permit.claim_dispatch() {
            // A prior admission may have transmitted the operation. Never
            // return a NotSent proof that could clear its durable fence.
            return Err(RequestFailure::new(ClientError::Busy, Delivery::MaybeSent));
        }
        let profile_matches = matches!(
            (record.protocol(), self.profile()),
            (RecoveryProtocol::Web4, OperationProfile::Web4)
                | (RecoveryProtocol::Web5, OperationProfile::Web5)
                | (
                    RecoveryProtocol::Readback,
                    OperationProfile::Web4 | OperationProfile::Web5
                )
        );
        if permit.record() != record || !profile_matches {
            return Err(not_sent(ClientError::SessionChanged));
        }
        self.check(generation, Some(record.scope()))
            .map_err(not_sent)?;
        let raw = std::str::from_utf8(&body).map_err(|_| not_sent(ClientError::Validation))?;
        let (fingerprint, headers) = match record.kind() {
            PendingKind::Journal(kind) => (
                web4::fingerprint(kind, record.target_id(), raw)
                    .map_err(|_| not_sent(ClientError::Validation))?,
                web4::write_headers(record),
            ),
            PendingKind::Readback(kind) => {
                let (fingerprint, create_code) =
                    readback::identity(kind, raw).map_err(|_| not_sent(ClientError::Validation))?;
                if record.readback_code() != create_code.as_deref() {
                    return Err(not_sent(ClientError::Validation));
                }
                (fingerprint, HeaderMap::new())
            }
        };
        if fingerprint != record.fingerprint() {
            return Err(not_sent(ClientError::Validation));
        }
        let route = write_route(record);
        let request = ProtectedRequest {
            method: Method::from_bytes(record.method().as_bytes()).expect("validated write method"),
            route: &route,
            body: Some(body),
            headers,
        };
        self.bearer(generation, Some(record.scope()), request, |reply| {
            reply.decode(decode)
        })
        .await
    }

    async fn bearer<T>(
        &self,
        generation: u64,
        scope: Option<&Scope>,
        request: ProtectedRequest<'_>,
        decode: impl FnOnce(&Reply) -> Result<T, RequestFailure>,
    ) -> Result<T, RequestFailure> {
        let not_sent = |error| RequestFailure::new(error, Delivery::NotSent);
        let access = self.access(generation, scope).await.map_err(not_sent)?;
        // Last check immediately before admitting the request. Concurrent
        // invalidation after admission is settled by the post-I/O check.
        self.check(generation, scope).map_err(not_sent)?;
        let response = self
            .inner
            .transport
            .request(
                request.method,
                request.route,
                Credentials::Bearer(access.header.clone()),
                request.body,
                request.headers,
            )
            .await;
        let delivery = match &response {
            Ok(reply) => Delivery::Response(reply.status),
            Err(failure) => failure.delivery,
        };
        if delivery == Delivery::Response(401) {
            let mut state = self.state();
            state
                .check(generation, scope)
                .map_err(|error| RequestFailure::new(error, delivery))?;
            if state.view.phase != Phase::Active
                || state
                    .access
                    .as_ref()
                    .is_none_or(|current| current.header != access.header)
            {
                return Err(RequestFailure::new(ClientError::SessionChanged, delivery));
            }
            state.require_reauthentication();
            return Err(RequestFailure::new(
                ClientError::AuthenticationRequired,
                delivery,
            ));
        }
        self.check(generation, scope)
            .map_err(|error| RequestFailure::new(error, delivery))?;
        let result = decode(&response?);
        self.check(generation, scope)
            .map_err(|error| RequestFailure::new(error, delivery))?;
        result
    }

    fn check(&self, generation: u64, scope: Option<&Scope>) -> Result<(), ClientError> {
        self.state().check(generation, scope)
    }

    async fn access(&self, generation: u64, scope: Option<&Scope>) -> Result<Access, ClientError> {
        let initial = {
            let state = self.state();
            state.check(generation, scope)?;
            let current = state
                .access
                .as_ref()
                .ok_or(ClientError::AuthenticationRequired)?;
            if state.view.phase == Phase::Active && current.expires > now() + REFRESH_WINDOW_SECONDS
            {
                return Ok(current.clone());
            }
            current.header.clone()
        };
        let mut cookie = self.inner.cookie.lock().await;
        {
            let mut state = self.state();
            state.check(generation, scope)?;
            let current = state
                .access
                .as_ref()
                .ok_or(ClientError::AuthenticationRequired)?;
            if state.view.phase == Phase::Active
                && ((current.header != initial && current.expires > now())
                    || current.expires > now() + REFRESH_WINDOW_SECONDS)
            {
                return Ok(current.clone());
            }
            state.view.phase = Phase::Refreshing;
        }
        let _guard = PhaseGuard {
            client: self.clone(),
            generation,
            phase: Phase::Refreshing,
        };
        self.refresh_locked(generation, &mut cookie).await?;
        let state = self.state();
        state.check(generation, scope)?;
        state
            .access
            .clone()
            .ok_or(ClientError::AuthenticationRequired)
    }

    async fn auth_post(
        &self,
        route: &'static str,
        cookie: Option<HeaderValue>,
        body: Option<Vec<u8>>,
    ) -> Result<Reply, ClientError> {
        self.inner
            .transport
            .request(
                Method::POST,
                route,
                Credentials::Auth(cookie),
                body,
                HeaderMap::new(),
            )
            .await
            .map_err(|failure| failure.error)
    }

    async fn login_locked(
        &self,
        generation: u64,
        cookie: &mut CookieState,
        username: String,
        password: String,
    ) -> Result<SessionView, ClientError> {
        self.expect_phase(generation, Phase::SigningIn)?;
        *cookie = CookieState::default();
        let body = serde_json::to_vec(&LoginRequest { username, password })
            .map_err(|_| ClientError::Validation)?;
        decode_object::<LoginRequest>(std::str::from_utf8(&body).expect("JSON bytes"))
            .map_err(|_| ClientError::Validation)?;
        let reply = self.auth_post(LOGIN, None, Some(body)).await?;
        let ticket = parse_ticket(reply, cookie)?;
        self.expect_phase(generation, Phase::SigningIn)?;
        let scope = self.verify(generation, Phase::SigningIn, &ticket).await?;
        self.activate(generation, Phase::SigningIn, ticket, scope)
    }

    async fn refresh_locked(
        &self,
        generation: u64,
        cookie: &mut CookieState,
    ) -> Result<SessionView, ClientError> {
        let (original_user, original_scope) = {
            let state = self.state();
            if state.view.generation != generation {
                return Err(ClientError::SessionChanged);
            }
            if state.view.phase == Phase::Active {
                return Ok(state.view.clone()); // another caller finished the refresh
            }
            if state.view.phase != Phase::Refreshing {
                return Err(ClientError::AuthenticationRequired);
            }
            (state.view.user.clone(), state.view.scope.clone())
        };
        // Moving the predecessor out before sending prevents a cancelled or
        // ambiguous call from ever rotating the same cookie a second time.
        let old = cookie
            .refresh
            .take()
            .filter(|cookie| cookie.expires > Instant::now())
            .ok_or(ClientError::AuthenticationRequired)?;
        let reply = self.auth_post(REFRESH, Some(old.header), None).await?;
        let ticket = parse_ticket(reply, cookie)?;
        self.expect_phase(generation, Phase::Refreshing)?;
        if Some(ticket.user.user_id) != original_user.map(|user| user.user_id) {
            return Err(ClientError::Protocol);
        }
        let scope = self.verify(generation, Phase::Refreshing, &ticket).await?;
        if scope != original_scope {
            return Err(ClientError::Protocol);
        }
        self.activate(generation, Phase::Refreshing, ticket, scope)
    }

    async fn logout_locked(
        &self,
        generation: u64,
        cookie: &mut CookieState,
    ) -> Result<SessionView, ClientError> {
        self.expect_phase(generation, Phase::SigningOut)?;
        cookie.refresh = None;
        let result = self
            .auth_post(LOGOUT, cookie.revoke.take(), None)
            .await
            .and_then(|reply| {
                reply.object::<Logout>().map_err(|failure| failure.error)?;
                if !matches!(read_cookie(&reply.headers), Ok(None)) {
                    return Err(ClientError::Protocol);
                }
                Ok(())
            });
        let mut state = self.state();
        if state.view.generation == generation && state.view.phase == Phase::SigningOut {
            state.view.phase = Phase::SignedOut;
        }
        result.map(|()| state.view.clone())
    }

    fn expect_phase(&self, generation: u64, phase: Phase) -> Result<(), ClientError> {
        let view = &self.state().view;
        if view.generation != generation || view.phase != phase {
            return Err(ClientError::SessionChanged);
        }
        Ok(())
    }

    async fn verify(
        &self,
        generation: u64,
        phase: Phase,
        ticket: &Ticket,
    ) -> Result<Option<Scope>, ClientError> {
        self.expect_phase(generation, phase)?;
        let me: CurrentUser = self.probe(ME, &ticket.access).await?;
        self.expect_phase(generation, phase)?;
        if me.user_id.get() != ticket.user.user_id || me.username != ticket.user.username {
            return Err(ClientError::Protocol);
        }
        let (actor, epoch) = match self.inner.profile {
            OperationProfile::LegacyWeb11 => return Ok(None),
            OperationProfile::Web4 => {
                let context: Web4Context = self
                    .probe("/api/v1/operations/context", &ticket.access)
                    .await?;
                if context.contract_version != "web4-v1" {
                    return Err(ClientError::Protocol);
                }
                (context.actor_user_id, context.deployment_epoch)
            }
            OperationProfile::Web5 => {
                let context: Web5Context = self
                    .probe("/api/v2/operations/context", &ticket.access)
                    .await?;
                if context.contract_version != "web5-resolution-v1"
                    || context.same_key_resend_enabled
                {
                    return Err(ClientError::Protocol);
                }
                (context.actor_user_id, context.deployment_epoch)
            }
        };
        if actor.get() != ticket.user.user_id {
            return Err(ClientError::Protocol);
        }
        Scope::from_verified_context(self.inner.transport.origin(), &epoch, actor.get())
            .map(Some)
            .ok_or(ClientError::Protocol)
    }

    async fn probe<T: DeserializeOwned>(
        &self,
        route: &str,
        access: &Access,
    ) -> Result<T, ClientError> {
        self.inner
            .transport
            .request(
                Method::GET,
                route,
                Credentials::Bearer(access.header.clone()),
                None,
                HeaderMap::new(),
            )
            .await
            .and_then(|reply| reply.object())
            .map_err(|failure| failure.error)
    }

    fn activate(
        &self,
        generation: u64,
        phase: Phase,
        ticket: Ticket,
        scope: Option<Scope>,
    ) -> Result<SessionView, ClientError> {
        let mut state = self.state();
        if state.view.generation != generation || state.view.phase != phase {
            return Err(ClientError::SessionChanged);
        }
        state.view.phase = Phase::Active;
        state.view.user = Some(ticket.user);
        state.view.scope = scope;
        state.access = Some(ticket.access);
        Ok(state.view.clone())
    }
}

fn require_read(request: &ProtectedRequest<'_>) -> Result<(), RequestFailure> {
    if !matches!(request.method, Method::GET | Method::HEAD) || request.body.is_some() {
        return Err(RequestFailure::new(
            ClientError::Validation,
            Delivery::NotSent,
        ));
    }
    Ok(())
}

pub(crate) fn write_route(record: &PendingWrite) -> String {
    let template = record.route_scope();
    match record.target_id() {
        Some(target) => {
            let target = target.to_string();
            template
                .replace("{saleId}", &target)
                .replace("{receiptId}", &target)
                .replace("{id:int}", &target)
        }
        None => template.to_owned(),
    }
}

impl State {
    fn check(&self, generation: u64, scope: Option<&Scope>) -> Result<(), ClientError> {
        if self.view.generation != generation
            || scope.is_some_and(|scope| self.view.scope.as_ref() != Some(scope))
        {
            return Err(ClientError::SessionChanged);
        }
        if !self.view.can_send() {
            return Err(ClientError::AuthenticationRequired);
        }
        Ok(())
    }

    fn require_reauthentication(&mut self) {
        self.view.generation += 1;
        self.view.phase = Phase::ReauthenticationRequired;
        self.access = None;
    }
}

pub struct Operation {
    client: SessionClient,
    action: Option<Action>,
    guard: PhaseGuard,
}

impl Operation {
    pub async fn run(mut self) -> Result<SessionView, ClientError> {
        let mut cookie = self.client.inner.cookie.lock().await;
        let generation = self.guard.generation;
        match self.action.take().expect("one auth operation") {
            Action::Login { username, password } => {
                self.client
                    .login_locked(generation, &mut cookie, username, password)
                    .await
            }
            Action::Refresh => self.client.refresh_locked(generation, &mut cookie).await,
            Action::Logout => self.client.logout_locked(generation, &mut cookie).await,
        }
    }
}

struct PhaseGuard {
    client: SessionClient,
    generation: u64,
    phase: Phase,
}

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        let mut state = self.client.state();
        if state.view.generation != self.generation || state.view.phase != self.phase {
            return;
        }
        match self.phase {
            Phase::SigningIn if state.view.user.is_none() => state.view.phase = Phase::SignedOut,
            Phase::SigningIn | Phase::Refreshing => state.require_reauthentication(),
            Phase::SigningOut => state.view.phase = Phase::SignedOut,
            _ => {}
        }
    }
}

struct Ticket {
    access: Access,
    user: SessionUser,
}

fn parse_ticket(reply: Reply, cookie: &mut CookieState) -> Result<Ticket, ClientError> {
    let auth: Authenticated = reply.object().map_err(|failure| failure.error)?;
    let rotated = read_cookie(&reply.headers)?.ok_or(ClientError::Protocol)?;
    if cookie.revoke.as_ref() == Some(&rotated.header) {
        return Err(ClientError::Protocol);
    }
    // A concurrent logout can revoke this new cookie even if the ticket
    // becomes stale before it can publish bearer access.
    cookie.revoke = Some(rotated.header.clone());
    cookie.refresh = Some(rotated);
    let expires = DateTime::parse_from_rfc3339(auth.expires_at_utc.as_str())
        .map_err(|_| ClientError::Protocol)?
        .timestamp();
    if expires <= now()
        || auth.access_token.is_empty()
        || auth
            .access_token
            .bytes()
            .any(|byte| !byte.is_ascii_graphic())
    {
        return Err(ClientError::Protocol);
    }
    let mut header = HeaderValue::from_str(&format!("Bearer {}", auth.access_token))
        .map_err(|_| ClientError::Protocol)?;
    header.set_sensitive(true);
    Ok(Ticket {
        access: Access { header, expires },
        user: session_user(auth.user),
    })
}

fn read_cookie(headers: &HeaderMap) -> Result<Option<RefreshCookie>, ClientError> {
    let mut values = headers.get_all(header::SET_COOKIE).iter();
    let first = values.next().ok_or(ClientError::Protocol)?;
    if values.next().is_some() {
        return Err(ClientError::Protocol);
    }
    let mut parts = first
        .to_str()
        .map_err(|_| ClientError::Protocol)?
        .split(';')
        .map(str::trim);
    let token = parts
        .next()
        .and_then(|part| part.strip_prefix("__Host-mydmsvn-rt="))
        .ok_or(ClientError::Protocol)?;
    let mut secure = false;
    let mut exclusive = false;
    let mut root = false;
    let mut strict = false;
    let mut age = None;
    for part in parts {
        let lower = part.to_ascii_lowercase();
        match lower.as_str() {
            "secure" if !secure => secure = true,
            "httponly" if !exclusive => exclusive = true,
            "path=/" if !root => root = true,
            "samesite=strict" if !strict => strict = true,
            _ if age.is_none() => {
                age = Some(
                    lower
                        .strip_prefix("max-age=")
                        .and_then(|age| age.parse::<u64>().ok())
                        .ok_or(ClientError::Protocol)?,
                );
            }
            _ => return Err(ClientError::Protocol),
        }
    }
    if !(secure && exclusive && root && strict) {
        return Err(ClientError::Protocol);
    }
    let age = match age {
        Some(0) if token.is_empty() => return Ok(None),
        Some(value) if value > 0 => value,
        _ => return Err(ClientError::Protocol),
    };
    let id = Uuid::parse_str(token).map_err(|_| ClientError::Protocol)?;
    if id.get_version_num() != 4
        || id.get_variant() != uuid::Variant::RFC4122
        || id.to_string() != token
    {
        return Err(ClientError::Protocol);
    }
    let mut value = HeaderValue::from_str(&format!("{REFRESH_COOKIE}={token}"))
        .map_err(|_| ClientError::Protocol)?;
    value.set_sensitive(true);
    let expires = Instant::now()
        .checked_add(Duration::from_secs(age))
        .ok_or(ClientError::Protocol)?;
    Ok(Some(RefreshCookie {
        header: value,
        expires,
    }))
}

fn session_user(user: CurrentUser) -> SessionUser {
    SessionUser {
        user_id: user.user_id.get(),
        username: user.username,
        display_name: user.display_name,
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as i64
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Web4Context {
    deployment_epoch: String,
    actor_user_id: PositiveInt32,
    contract_version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Web5Context {
    deployment_epoch: String,
    actor_user_id: PositiveInt32,
    contract_version: String,
    same_key_resend_enabled: bool,
}

#[cfg(test)]
#[path = "auth_live_test.rs"]
mod live_tests;

#[cfg(test)]
#[path = "auth_tls_test.rs"]
mod tls_tests;
