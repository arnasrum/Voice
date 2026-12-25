use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use voice_protocol::ErrorResponse;

pub(crate) const DEFAULT_AUTH_LIMIT: u32 = 20;
pub(crate) const DEFAULT_AUTH_WINDOW: Duration = Duration::from_secs(5 * 60);
pub(crate) const DEFAULT_MAX_AUTH_BUCKETS: usize = 4096;

pub(crate) const DEFAULT_ACCOUNT_FAILURE_LIMIT: u32 = 5;
pub(crate) const DEFAULT_ACCOUNT_FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);
pub(crate) const DEFAULT_ACCOUNT_LOCKOUT: Duration = Duration::from_secs(15 * 60);
pub(crate) const DEFAULT_MAX_ACCOUNT_BUCKETS: usize = 4096;

const TOO_MANY_ATTEMPTS: &str = "Too many authentication attempts. Try again later.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct NetRule {
    network: IpAddr,
    prefix: u8,
}

impl NetRule {
    fn contains(self, ip: IpAddr) -> bool {
        match (ip, self.network) {
            (IpAddr::V4(ip), IpAddr::V4(network)) => {
                mask_v4(ip, self.prefix) == mask_v4(network, self.prefix)
            }
            (IpAddr::V6(ip), IpAddr::V6(network)) => {
                mask_v6(ip, self.prefix) == mask_v6(network, self.prefix)
            }
            _ => false,
        }
    }
}

fn mask_v4(ip: Ipv4Addr, prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::from(ip) & (u32::MAX << (32 - u32::from(prefix)))
    }
}

fn mask_v6(ip: Ipv6Addr, prefix: u8) -> u128 {
    if prefix == 0 {
        0
    } else {
        u128::from(ip) & (u128::MAX << (128 - u32::from(prefix)))
    }
}

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => IpAddr::V4(ip),
            None => IpAddr::V6(ip),
        },
        IpAddr::V4(_) => ip,
    }
}

/// Networks whose connections are allowed to supply forwarded client
/// addresses. Forwarded headers are ignored for connections from anywhere
/// else.
#[derive(Clone, Debug, Default)]
pub(crate) struct TrustedProxies {
    rules: Vec<NetRule>,
}

impl TrustedProxies {
    pub(crate) fn loopback() -> Self {
        Self {
            rules: vec![
                NetRule {
                    network: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    prefix: 8,
                },
                NetRule {
                    network: IpAddr::V6(Ipv6Addr::LOCALHOST),
                    prefix: 128,
                },
            ],
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let mut rules = Vec::new();
        for token in raw.split(',') {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            let (address, prefix) = match token.split_once('/') {
                Some((address, prefix)) => {
                    let prefix = prefix
                        .parse::<u8>()
                        .map_err(|_| format!("invalid trusted proxy prefix in {token:?}"))?;
                    (address, Some(prefix))
                }
                None => (token, None),
            };
            let network = address
                .parse::<IpAddr>()
                .map_err(|_| format!("invalid trusted proxy address {token:?}"))?;
            let network = normalize_ip(network);
            let max_prefix = match network {
                IpAddr::V4(_) => 32,
                IpAddr::V6(_) => 128,
            };
            let prefix = prefix.unwrap_or(max_prefix);
            if prefix > max_prefix {
                return Err(format!(
                    "trusted proxy prefix must be between 0 and {max_prefix} in {token:?}"
                ));
            }
            rules.push(NetRule { network, prefix });
        }
        if rules.is_empty() {
            return Err("trusted proxy list must contain at least one IP or CIDR".to_owned());
        }
        Ok(Self { rules })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        let ip = normalize_ip(ip);
        self.rules.iter().any(|rule| rule.contains(ip))
    }

    fn client_ip(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let peer = normalize_ip(peer);
        if !self.contains(peer) {
            return peer;
        }
        let mut chain = Vec::new();
        for value in headers.get_all("x-forwarded-for") {
            let Ok(value) = value.to_str() else {
                continue;
            };
            for part in value.split(',') {
                if let Ok(ip) = part.trim().parse::<IpAddr>() {
                    chain.push(normalize_ip(ip));
                }
            }
        }
        chain.push(peer);
        // Walk from the nearest hop backwards. Only trusted proxy addresses
        // may sit between the real client and this server; the first
        // untrusted address is the client. This ignores arbitrary leftmost
        // X-Forwarded-For values supplied by the client.
        for ip in chain.into_iter().rev() {
            if !self.contains(ip) {
                return ip;
            }
        }
        peer
    }
}

#[derive(Clone, Copy, Debug)]
struct Bucket {
    start: Instant,
    count: u32,
}

#[derive(Clone, Copy, Debug)]
struct AccountBucket {
    window_start: Instant,
    failures: u32,
    locked_until: Option<Instant>,
    expires_at: Instant,
}

fn account_key(username_key: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(username_key.as_bytes()).into()
}

#[derive(Debug)]
pub(crate) struct AccountLimiter {
    buckets: Mutex<HashMap<[u8; 32], AccountBucket>>,
    failure_limit: u32,
    failure_window: Duration,
    lockout: Duration,
    max_buckets: usize,
}

impl AccountLimiter {
    pub(crate) fn new(
        failure_limit: u32,
        failure_window: Duration,
        lockout: Duration,
        max_buckets: usize,
    ) -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
            failure_limit: failure_limit.max(1),
            failure_window,
            lockout,
            max_buckets: max_buckets.max(1),
        }
    }

    /// Atomically reserves one sign-in attempt for this username. The
    /// reservation counts as a failure unless the sign-in later calls
    /// [`Self::clear`], so concurrent requests cannot bypass the budget between
    /// the lock check and password verification.
    pub(crate) fn begin(&self, username_key: &str) -> Result<(), Duration> {
        self.begin_at(username_key, Instant::now())
    }

    fn begin_at(&self, username_key: &str, now: Instant) -> Result<(), Duration> {
        let key = account_key(username_key);
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        buckets.retain(|_, bucket| now < bucket.expires_at);
        if let Some(bucket) = buckets.get_mut(&key) {
            if let Some(until) = bucket.locked_until {
                if now < until {
                    return Err(until.saturating_duration_since(now));
                }
                *bucket = self.fresh_bucket(now);
                return Ok(());
            }
            if now.saturating_duration_since(bucket.window_start) >= self.failure_window {
                *bucket = self.fresh_bucket(now);
                return Ok(());
            }
            bucket.failures = bucket.failures.saturating_add(1);
            if bucket.failures >= self.failure_limit {
                let until = now + self.lockout;
                bucket.locked_until = Some(until);
                bucket.expires_at = until.max(bucket.window_start + self.failure_window);
            }
            return Ok(());
        }
        if buckets.len() >= self.max_buckets
            && let Some(oldest) = buckets
                .iter()
                .min_by_key(|(_, bucket)| {
                    (
                        bucket.locked_until.is_some_and(|until| now < until),
                        bucket.expires_at,
                    )
                })
                .map(|(key, _)| *key)
        {
            buckets.remove(&oldest);
        }
        buckets.insert(key, self.fresh_bucket(now));
        Ok(())
    }

    fn fresh_bucket(&self, now: Instant) -> AccountBucket {
        let until = (self.failure_limit <= 1).then_some(now + self.lockout);
        AccountBucket {
            window_start: now,
            failures: 1,
            locked_until: until,
            expires_at: until
                .map(|until| until.max(now + self.failure_window))
                .unwrap_or(now + self.failure_window),
        }
    }

    pub(crate) fn clear(&self, username_key: &str) {
        let key = account_key(username_key);
        self.buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&key);
    }
}

#[derive(Debug)]
pub(crate) struct AuthRateLimiter {
    buckets: Mutex<HashMap<IpAddr, Bucket>>,
    limit: u32,
    window: Duration,
    max_buckets: usize,
}

impl AuthRateLimiter {
    pub(crate) fn new(limit: u32, window: Duration, max_buckets: usize) -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
            limit: limit.max(1),
            window,
            max_buckets: max_buckets.max(1),
        }
    }

    fn check(&self, ip: IpAddr) -> Result<(), Duration> {
        self.check_at(ip, Instant::now())
    }

    fn check_at(&self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        let ip = normalize_ip(ip);
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        buckets.retain(|_, bucket| now.saturating_duration_since(bucket.start) < self.window);
        if let Some(bucket) = buckets.get_mut(&ip) {
            if bucket.count >= self.limit {
                return Err((bucket.start + self.window).saturating_duration_since(now));
            }
            bucket.count += 1;
            return Ok(());
        }
        if buckets.len() >= self.max_buckets
            && let Some(oldest) = buckets
                .iter()
                .min_by_key(|(_, bucket)| bucket.start)
                .map(|(ip, _)| *ip)
        {
            buckets.remove(&oldest);
        }
        buckets.insert(
            ip,
            Bucket {
                start: now,
                count: 1,
            },
        );
        Ok(())
    }
}

pub(crate) struct AuthGate {
    limiter: AuthRateLimiter,
    accounts: AccountLimiter,
    trusted_proxies: TrustedProxies,
}

impl AuthGate {
    pub(crate) fn new(trusted_proxies: TrustedProxies) -> Self {
        Self {
            limiter: AuthRateLimiter::new(
                DEFAULT_AUTH_LIMIT,
                DEFAULT_AUTH_WINDOW,
                DEFAULT_MAX_AUTH_BUCKETS,
            ),
            accounts: AccountLimiter::new(
                DEFAULT_ACCOUNT_FAILURE_LIMIT,
                DEFAULT_ACCOUNT_FAILURE_WINDOW,
                DEFAULT_ACCOUNT_LOCKOUT,
                DEFAULT_MAX_ACCOUNT_BUCKETS,
            ),
            trusted_proxies,
        }
    }

    pub(crate) fn begin_account_attempt(&self, username_key: &str) -> Result<(), Duration> {
        self.accounts.begin(username_key)
    }

    pub(crate) fn clear_account(&self, username_key: &str) {
        self.accounts.clear(username_key);
    }
}

pub(crate) async fn rate_limit(
    State(gate): State<Arc<AuthGate>>,
    mut request: Request,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| peer.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let ip = gate.trusted_proxies.client_ip(peer, request.headers());
    match gate.limiter.check(ip) {
        Ok(()) => {
            request.extensions_mut().insert(Arc::clone(&gate));
            next.run(request).await
        }
        Err(retry_after) => too_many_attempts(retry_after),
    }
}

pub(crate) fn too_many_attempts(retry_after: Duration) -> Response {
    let seconds = retry_after.as_millis().div_ceil(1000).max(1);
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(ErrorResponse {
            message: TOO_MANY_ATTEMPTS.to_owned(),
        }),
    )
        .into_response();
    response.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from_str(&seconds.to_string())
            .unwrap_or_else(|_| HeaderValue::from_static("1")),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(value: &str) -> IpAddr {
        value.parse().unwrap()
    }

    fn headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn trusted_proxy_list_parses_single_addresses_and_cidrs() {
        let proxies = TrustedProxies::parse("127.0.0.0/8, 10.1.2.3, ::1/128").unwrap();
        assert!(proxies.contains(ip("127.9.8.7")));
        assert!(proxies.contains(ip("10.1.2.3")));
        assert!(proxies.contains(ip("::1")));
        assert!(!proxies.contains(ip("10.1.2.4")));
        assert!(TrustedProxies::parse("10.0.0.0/33").is_err());
        assert!(TrustedProxies::parse("not-an-ip").is_err());
        assert!(TrustedProxies::parse(" , ").is_err());
    }

    #[test]
    fn untrusted_peer_ignores_forwarded_headers() {
        let proxies = TrustedProxies::parse("10.0.0.0/8").unwrap();
        let peer = ip("198.51.100.10");
        assert_eq!(
            proxies.client_ip(peer, &headers("203.0.113.1, 203.0.113.2")),
            peer
        );
    }

    #[test]
    fn trusted_proxy_uses_rightmost_untrusted_forwarded_address() {
        let proxies = TrustedProxies::parse("10.0.0.0/8, 127.0.0.0/8").unwrap();
        let peer = ip("127.0.0.1");
        assert_eq!(
            proxies.client_ip(peer, &headers("203.0.113.1, 198.51.100.2, 10.0.0.3")),
            ip("198.51.100.2")
        );
        // A client-supplied leftmost X-Forwarded-For value cannot move it
        // out of the real client's bucket.
        assert_eq!(
            proxies.client_ip(peer, &headers("192.0.2.99, 198.51.100.2")),
            ip("198.51.100.2")
        );
        let mut multiple = HeaderMap::new();
        multiple.append("x-forwarded-for", HeaderValue::from_static("192.0.2.1"));
        multiple.append("x-forwarded-for", HeaderValue::from_static("198.51.100.2"));
        assert_eq!(proxies.client_ip(peer, &multiple), ip("198.51.100.2"));
        // With no usable forwarded address, the proxy itself is the peer.
        assert_eq!(proxies.client_ip(peer, &HeaderMap::new()), peer);
    }

    #[test]
    fn limiter_rejects_bursts_per_ip_and_allows_independent_ips() {
        let limiter = AuthRateLimiter::new(2, Duration::from_secs(60), 16);
        let now = Instant::now();
        assert!(limiter.check_at(ip("203.0.113.1"), now).is_ok());
        assert!(limiter.check_at(ip("203.0.113.1"), now).is_ok());
        let retry = limiter
            .check_at(ip("203.0.113.1"), now)
            .expect_err("third attempt is limited");
        assert!(retry > Duration::ZERO && retry <= Duration::from_secs(60));
        assert!(limiter.check_at(ip("203.0.113.2"), now).is_ok());
        assert!(limiter.check_at(ip("203.0.113.2"), now).is_ok());
        assert!(limiter.check_at(ip("203.0.113.2"), now).is_err());
    }

    async fn test_state() -> Option<Arc<crate::http::AppState>> {
        use std::sync::Arc;

        use crate::{
            http::{AppState, AttachmentLimits, hash_password, text::TextState},
            previews::PreviewConfig,
            store::Store,
        };

        let url = std::env::var("DATABASE_URL").ok()?;
        let store = Store::connect(&url).await.ok()?;
        Some(Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, tokio::sync::broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(AttachmentLimits::default()),
            previews: PreviewConfig::disabled(),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        }))
    }

    fn unique_code() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!(
            "{:0>43}",
            nanos
                .wrapping_mul(1_000_003)
                .wrapping_add(u128::from(sequence))
        )
    }

    fn unique_name(tag: &str) -> String {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        format!("{tag}{}", &suffix[..16])
    }

    fn key(value: &str) -> String {
        use caseless::Caseless;
        use unicode_normalization::UnicodeNormalization;
        value.nfd().default_case_fold().nfc().collect()
    }

    async fn post(
        client: &reqwest::Client,
        addr: SocketAddr,
        path: &str,
        forwarded_for: Option<&str>,
        bearer: Option<&str>,
        body: &str,
    ) -> (StatusCode, Option<String>, String) {
        let mut request = client
            .post(format!("http://{addr}{path}"))
            .header("content-type", "application/json")
            .header(
                "x-voice-protocol",
                voice_protocol::PROTOCOL_VERSION.to_string(),
            )
            .header("x-voice-client-version", voice_protocol::APP_VERSION)
            .body(body.to_owned());
        if let Some(value) = forwarded_for {
            request = request.header("x-forwarded-for", value);
        }
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.expect("request");
        let status = response.status();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        (status, retry_after, response.text().await.expect("body"))
    }

    async fn create_account(
        client: &reqwest::Client,
        addr: SocketAddr,
        state: &Arc<crate::http::AppState>,
        tag: &str,
    ) -> String {
        let invite = unique_code();
        state
            .store
            .create_invite(&crate::secret::provided_digest(&invite).unwrap(), 24)
            .await
            .unwrap();
        let username = unique_name(tag);
        let token = unique_code();
        let body = serde_json::json!({
            "invite": invite,
            "username": username,
            "password": "password123",
            "display_name": unique_name("Member"),
        })
        .to_string();
        let created = post(
            client,
            addr,
            "/v1/signup",
            Some("203.0.113.200"),
            Some(&token),
            &body,
        )
        .await;
        assert_eq!(created.0, StatusCode::CREATED, "{}", created.2);
        username
    }

    async fn signin_attempt(
        client: &reqwest::Client,
        addr: SocketAddr,
        forwarded_for: &str,
        username: &str,
        password: &str,
    ) -> (StatusCode, Option<String>, String) {
        let token = unique_code();
        let body = serde_json::json!({
            "username": username,
            "password": password,
        })
        .to_string();
        post(
            client,
            addr,
            "/v1/signin",
            Some(forwarded_for),
            Some(&token),
            &body,
        )
        .await
    }

    #[tokio::test]
    async fn failed_signins_lock_account_across_ips_and_recover() {
        let Some(state) = test_state().await else {
            return;
        };
        let lockout = Duration::from_millis(900);
        let gate = Arc::new(AuthGate {
            limiter: AuthRateLimiter::new(200, Duration::from_secs(60), 64),
            accounts: AccountLimiter::new(2, Duration::from_secs(60), lockout, 64),
            trusted_proxies: TrustedProxies::loopback(),
        });
        let inspect_gate = Arc::clone(&gate);
        let app = crate::http::app_router_with_gate(Arc::clone(&state), gate);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::new();

        // Case-folding variants share one failure budget across distinct IPs.
        let target = create_account(&client, addr, &state, "target").await;
        assert_eq!(
            signin_attempt(&client, addr, "203.0.113.1", &target, "wrong-password",)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            signin_attempt(
                &client,
                addr,
                "203.0.113.2",
                &target.to_uppercase(),
                "wrong-password",
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        let mut permits = Vec::new();
        for _ in 0..4 {
            permits.push(state.hash_slots.clone().acquire_owned().await.unwrap());
        }
        let locked = tokio::time::timeout(
            Duration::from_millis(500),
            signin_attempt(&client, addr, "203.0.113.3", &target, "password123"),
        )
        .await
        .expect("account lock must reject before hash verification");
        assert_eq!(locked.0, StatusCode::TOO_MANY_REQUESTS);
        let retry_after: u64 = locked
            .1
            .as_deref()
            .expect("lock includes Retry-After")
            .parse()
            .unwrap();
        assert!(retry_after >= 1);
        assert!(locked.2.contains("Too many authentication attempts"));
        drop(permits);
        assert_eq!(
            signin_attempt(&client, addr, "203.0.113.4", &target, "password123")
                .await
                .2,
            locked.2
        );

        // Unknown and removed usernames behave like an existing locked
        // account; neither response reveals account existence.
        let unknown = unique_name("unknown");
        let removed = create_account(&client, addr, &state, "removed").await;
        let removed_id = state
            .store
            .password_account(&key(&removed))
            .await
            .unwrap()
            .unwrap()
            .0;
        assert!(state.store.remove_member(removed_id).await.unwrap());
        for (index, username) in [&unknown, &removed].into_iter().enumerate() {
            let ip = format!("203.0.113.{}", 20 + index);
            assert_eq!(
                signin_attempt(&client, addr, &ip, username, "wrong-password")
                    .await
                    .0,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                signin_attempt(&client, addr, &ip, username, "wrong-password")
                    .await
                    .0,
                StatusCode::UNAUTHORIZED
            );
            let denied = signin_attempt(&client, addr, &ip, username, "wrong-password").await;
            assert_eq!(denied.0, StatusCode::TOO_MANY_REQUESTS);
            assert!(denied.2.contains("Too many authentication attempts"));
            assert!(denied.1.is_some());
        }

        // A successful sign-in clears accumulated failures.
        let reset = create_account(&client, addr, &state, "reset").await;
        assert_eq!(
            signin_attempt(&client, addr, "203.0.113.5", &reset, "wrong-password")
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            signin_attempt(&client, addr, "203.0.113.6", &reset, "password123")
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(
            signin_attempt(&client, addr, "203.0.113.7", &reset, "wrong-password")
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            signin_attempt(&client, addr, "203.0.113.8", &reset, "password123")
                .await
                .0,
            StatusCode::OK
        );

        // Lockout is temporary; attempts during the lock do not extend it.
        let expiry = create_account(&client, addr, &state, "expiry").await;
        for _ in 0..2 {
            assert_eq!(
                signin_attempt(&client, addr, "203.0.113.9", &expiry, "wrong-password")
                    .await
                    .0,
                StatusCode::UNAUTHORIZED
            );
        }
        let expiry_key = account_key(&key(&expiry));
        let locked_before = inspect_gate
            .accounts
            .buckets
            .lock()
            .unwrap()
            .get(&expiry_key)
            .unwrap()
            .locked_until;
        assert_eq!(
            signin_attempt(&client, addr, "203.0.113.10", &expiry, "password123")
                .await
                .0,
            StatusCode::TOO_MANY_REQUESTS
        );
        let locked_after = inspect_gate
            .accounts
            .buckets
            .lock()
            .unwrap()
            .get(&expiry_key)
            .unwrap()
            .locked_until;
        assert_eq!(
            locked_before, locked_after,
            "a rejected attempt must not extend the lockout"
        );
        tokio::time::sleep(lockout + Duration::from_millis(150)).await;
        assert_eq!(
            signin_attempt(&client, addr, "203.0.113.11", &expiry, "password123")
                .await
                .0,
            StatusCode::OK
        );

        // An administrator can recover a locked account by issuing a
        // password reset; completing it clears the lock.
        let reset_user = create_account(&client, addr, &state, "resetlock").await;
        for _ in 0..2 {
            assert_eq!(
                signin_attempt(&client, addr, "203.0.113.12", &reset_user, "wrong-password",)
                    .await
                    .0,
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(
            signin_attempt(&client, addr, "203.0.113.13", &reset_user, "password123",)
                .await
                .0,
            StatusCode::TOO_MANY_REQUESTS
        );
        let member_id = state
            .store
            .password_account(&key(&reset_user))
            .await
            .unwrap()
            .unwrap()
            .0;
        let reset_secret = crate::secret::Secret::generate().unwrap();
        assert!(
            state
                .store
                .issue_password_reset(member_id, &reset_secret.digest, 1)
                .await
                .unwrap()
        );
        let new_token = unique_code();
        let reset_body = serde_json::json!({
            "username": reset_user,
            "reset_token": reset_secret.value,
            "password": "new-password123",
        })
        .to_string();
        assert_eq!(
            post(
                &client,
                addr,
                "/v1/password-reset",
                Some("203.0.113.14"),
                Some(&new_token),
                &reset_body,
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            signin_attempt(
                &client,
                addr,
                "203.0.113.15",
                &reset_user,
                "new-password123",
            )
            .await
            .0,
            StatusCode::OK
        );

        server.abort();
    }

    #[tokio::test]
    async fn password_endpoints_limit_per_real_ip_without_side_effects() {
        let Some(state) = test_state().await else {
            return;
        };
        let invite = unique_code();
        state
            .store
            .create_invite(&crate::secret::provided_digest(&invite).unwrap(), 24)
            .await
            .unwrap();
        let gate = Arc::new(AuthGate {
            limiter: AuthRateLimiter::new(2, Duration::from_secs(2), 16),
            accounts: AccountLimiter::new(2, Duration::from_secs(60), Duration::from_secs(60), 16),
            trusted_proxies: TrustedProxies::loopback(),
        });
        let app = crate::http::app_router_with_gate(Arc::clone(&state), gate);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::new();

        // Fill one client-IP bucket with malformed sign-in requests.
        let real_client = "203.0.113.10";
        assert_eq!(
            post(&client, addr, "/v1/signin", Some(real_client), None, "{}")
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            post(
                &client,
                addr,
                "/v1/signin",
                Some("198.51.100.99, 203.0.113.10"),
                None,
                "{}",
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );

        // A spoofed leftmost X-Forwarded-For value maps to the same bucket,
        // and rejection happens before acquiring a password-hash slot.
        let mut permits = Vec::new();
        for _ in 0..4 {
            permits.push(state.hash_slots.clone().acquire_owned().await.unwrap());
        }
        let limited = tokio::time::timeout(
            Duration::from_millis(500),
            post(
                &client,
                addr,
                "/v1/signin",
                Some("192.0.2.99, 203.0.113.10"),
                None,
                r#"{"username":"nobody","password":"password123"}"#,
            ),
        )
        .await
        .expect("rate limiting must not wait for a hash slot");
        assert_eq!(limited.0, StatusCode::TOO_MANY_REQUESTS);
        let retry_after: u64 = limited
            .1
            .as_deref()
            .expect("429 includes Retry-After")
            .parse()
            .unwrap();
        assert!(retry_after >= 1);
        assert!(limited.2.contains("Too many authentication attempts"));
        drop(permits);

        // A different client IP has its own bucket.
        assert_eq!(
            post(
                &client,
                addr,
                "/v1/signin",
                Some("203.0.113.11"),
                None,
                r#"{"username":"nobody","password":"password123"}"#,
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );

        // Password endpoints share one bucket. A rejected valid signup
        // leaves the invite unused and creates no account.
        let shared_ip = "203.0.113.12";
        assert_eq!(
            post(&client, addr, "/v1/signin", Some(shared_ip), None, "{}")
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            post(&client, addr, "/v1/signup", Some(shared_ip), None, "{}")
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        let username = unique_name("limited");
        let display = unique_name("Limited");
        let token = unique_code();
        let valid_signup = serde_json::json!({
            "invite": invite,
            "username": username,
            "password": "password123",
            "display_name": display,
        })
        .to_string();
        assert_eq!(
            post(
                &client,
                addr,
                "/v1/signup",
                Some(shared_ip),
                Some(&token),
                &valid_signup,
            )
            .await
            .0,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert!(
            state
                .store
                .invite_usable(&crate::secret::provided_digest(&invite).unwrap())
                .await
                .unwrap()
        );
        assert!(
            state
                .store
                .password_account(&key(&username))
                .await
                .unwrap()
                .is_none()
        );

        // Once the window expires, the same IP can sign up.
        tokio::time::sleep(Duration::from_millis(2100)).await;
        let signup = post(
            &client,
            addr,
            "/v1/signup",
            Some(shared_ip),
            Some(&token),
            &valid_signup,
        )
        .await;
        assert_eq!(signup.0, StatusCode::CREATED, "{}", signup.2);
        assert!(
            !state
                .store
                .invite_usable(&crate::secret::provided_digest(&invite).unwrap())
                .await
                .unwrap()
        );

        // Rejected sign-in attempts create no session for the supplied token.
        let session_ip = "203.0.113.13";
        for _ in 0..2 {
            assert_eq!(
                post(
                    &client,
                    addr,
                    "/v1/signin",
                    Some(session_ip),
                    None,
                    &serde_json::json!({
                        "username": username,
                        "password": "wrong-password",
                    })
                    .to_string(),
                )
                .await
                .0,
                StatusCode::UNAUTHORIZED
            );
        }
        let session_token = unique_code();
        assert_eq!(
            post(
                &client,
                addr,
                "/v1/signin",
                Some(session_ip),
                Some(&session_token),
                &serde_json::json!({
                    "username": username,
                    "password": "password123",
                })
                .to_string(),
            )
            .await
            .0,
            StatusCode::TOO_MANY_REQUESTS
        );
        let home = client
            .get(format!("http://{addr}/v1/home"))
            .bearer_auth(&session_token)
            .header(
                "x-voice-protocol",
                voice_protocol::PROTOCOL_VERSION.to_string(),
            )
            .header("x-voice-client-version", voice_protocol::APP_VERSION)
            .send()
            .await
            .expect("home request");
        assert_eq!(home.status(), StatusCode::UNAUTHORIZED);

        server.abort();
    }

    #[test]
    fn account_limiter_locks_temporarily_and_bounds_memory() {
        let window = Duration::from_secs(20);
        let lockout = Duration::from_secs(10);
        let limiter = AccountLimiter::new(2, window, lockout, 2);
        let now = Instant::now();
        assert!(limiter.begin_at("alice", now).is_ok());
        assert!(limiter.begin_at("alice", now).is_ok());
        let retry = limiter
            .begin_at("alice", now)
            .expect_err("second attempt locks the account");
        assert!(retry > Duration::ZERO && retry <= lockout);
        assert!(limiter.begin_at("bob", now).is_ok());

        // Attempts rejected during the lockout do not extend it.
        let locked = account_key("alice");
        let before = limiter
            .buckets
            .lock()
            .unwrap()
            .get(&locked)
            .unwrap()
            .locked_until;
        assert!(
            limiter
                .begin_at("alice", now + Duration::from_secs(5))
                .is_err()
        );
        let after = limiter
            .buckets
            .lock()
            .unwrap()
            .get(&locked)
            .unwrap()
            .locked_until;
        assert_eq!(before, after);
        assert!(limiter.begin_at("alice", now + lockout).is_ok());
        assert!(
            limiter
                .begin_at("alice", now + lockout + Duration::from_millis(1))
                .is_ok()
        );
        assert!(
            limiter
                .begin_at("alice", now + lockout + Duration::from_millis(2))
                .is_err(),
            "the fresh window has the same failure budget"
        );

        limiter.clear("alice");
        let base = now + Duration::from_secs(60);
        assert!(limiter.begin_at("alice", base).is_ok());
        assert!(limiter.begin_at("alice", base).is_ok());
        assert!(limiter.begin_at("bob", base).is_ok());
        assert!(limiter.begin_at("carol", base).is_ok());
        assert!(limiter.buckets.lock().unwrap().len() <= 2);
        assert!(
            limiter.begin_at("alice", base).is_err(),
            "locked entries are evicted only after unlocked entries"
        );
    }

    #[test]
    fn account_limiter_reservations_are_atomic_across_threads() {
        let limiter = Arc::new(AccountLimiter::new(
            5,
            Duration::from_secs(60),
            Duration::from_secs(60),
            16,
        ));
        let barrier = Arc::new(std::sync::Barrier::new(16));
        let mut handles = Vec::new();
        for _ in 0..16 {
            let limiter = Arc::clone(&limiter);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                limiter.begin("alice").is_ok()
            }));
        }
        let allowed = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .filter(|allowed| *allowed)
            .count();
        assert_eq!(allowed, 5);
    }

    #[test]
    fn limiter_expires_windows_and_bounds_memory() {
        let window = Duration::from_secs(10);
        let limiter = AuthRateLimiter::new(1, window, 2);
        let now = Instant::now();
        assert!(limiter.check_at(ip("203.0.113.1"), now).is_ok());
        assert!(limiter.check_at(ip("203.0.113.1"), now).is_err());
        let later = now + window;
        assert!(limiter.check_at(ip("203.0.113.1"), later).is_ok());

        // At capacity, old active buckets are evicted rather than growing.
        assert!(limiter.check_at(ip("203.0.113.2"), later).is_ok());
        assert!(limiter.check_at(ip("203.0.113.3"), later).is_ok());
        assert!(limiter.buckets.lock().unwrap().len() <= 2);
    }
}
