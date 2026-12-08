use std::{
    net::{Ipv6Addr, SocketAddr},
    time::Instant,
};

use axum::{
    Router,
    body::Body,
    extract::{Request, connect_info::MockConnectInfo},
};
use parking_lot::Mutex;
use tower::ServiceExt as _;

use super::*;
use crate::runtime::{
    canopy::link::testing::{FakeCanopy, FakeEnroller, registration},
    db::DbHandle,
    metadata::{
        Peer, ServiceState,
        callers::{Callers, Lookup, PodKey},
        check_reports::CheckReports,
        service,
        sessions::{Sessions, tests::manual_clock},
    },
    secrets::Cipher,
};

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";
const FROM: &str = "[fd5e:1:2:301::5]:40000";
const TOKEN: &str = "eyJhbGciOiJFUzI1NiJ9.e30.c2lnbmVk";

fn issued() -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "expires_at": "2026-12-04T01:00:00Z",
        "subject": "app:tamanu-central:demo",
        "token": TOKEN,
    }))
    .unwrap()
}

/// Canopy issuing a token for every request.
fn issuing() -> Arc<FakeCanopy> {
    FakeCanopy::answering(|_| Ok((200, issued())))
}

/// Callers that find whichever caller a test sets.
struct FixedCaller(Mutex<Caller>);

impl Callers for FixedCaller {
    type Caller = Caller;

    async fn lookup(&self, _source: Ipv6Addr) -> Lookup<Caller> {
        Lookup::Found(self.0.lock().clone())
    }
}

fn app_caller(canopy_oidc: Option<CanopyOidc>, canopy_type: Option<&str>) -> Caller {
    Caller {
        app: Some(AppCaller {
            name: AppName::new_unchecked("demo"),
            pod: web_pod(),
            canopy_oidc,
            reports_checks: false,
            canopy_type: canopy_type.map(str::to_owned),
        }),
    }
}

fn web_pod() -> PodKey {
    PodKey {
        kind: crate::defs::resource::ResourceKind::Deployment,
        name: "web".to_owned(),
        anonymous: false,
    }
}

fn audiences(listed: &[&str]) -> Option<CanopyOidc> {
    Some(CanopyOidc::Audiences(
        listed.iter().map(|a| (*a).to_owned()).collect(),
    ))
}

struct Rig {
    db: DbHandle,
    canopy: Arc<FakeCanopy>,
    link: Arc<CanopyLink>,
    caller: Arc<FixedCaller>,
    sessions: Sessions,
    tokens: IdentityTokens,
}

impl Rig {
    async fn new(canopy: Arc<FakeCanopy>) -> Self {
        Self::with_limits(canopy, QUOTA, CANOPY_TIMEOUT).await
    }

    async fn with_limits(canopy: Arc<FakeCanopy>, quota: Quota, timeout: Duration) -> Self {
        let rig = Self::not_enrolled(canopy, quota, timeout);
        rig.link
            .import_registration_for_tests(registration(SERVER))
            .await;
        rig
    }

    fn not_enrolled(canopy: Arc<FakeCanopy>, quota: Quota, timeout: Duration) -> Self {
        let db = DbHandle::open_in_memory().unwrap();
        let link = Arc::new(CanopyLink::load_with(
            db.clone(),
            Arc::new(Cipher::for_tests()),
            Instant::now(),
            Arc::clone(&canopy) as _,
            FakeEnroller::answering([]),
        ));
        let (clock, _) = manual_clock(1_000);
        Self {
            db,
            canopy,
            tokens: IdentityTokens::with_limits(Arc::clone(&link), quota, timeout),
            link,
            caller: Arc::new(FixedCaller(Mutex::new(app_caller(
                Some(CanopyOidc::Any),
                Some("tamanu-central"),
            )))),
            sessions: Sessions::new([7; 32], clock),
        }
    }

    fn set_caller(&self, caller: Caller) {
        *self.caller.0.lock() = caller;
    }

    fn service(&self) -> Router {
        service(
            ServiceState {
                sessions: self.sessions.clone(),
                callers: Arc::clone(&self.caller),
            },
            self.tokens.clone(),
            CheckReports::new(
                self.db.clone(),
                Default::default(),
                crate::oi::shells::ShellRegistry::new(),
            ),
        )
        .layer(MockConnectInfo(FROM.parse::<SocketAddr>().unwrap()))
    }

    fn request(&self, query: &str) -> Request {
        let token = self
            .sessions
            .mint(&Peer::of(FROM.parse().unwrap()).network, 60);
        Request::builder()
            .uri(format!("{IDENTITY_TOKEN_PATH}{query}"))
            .header("metadata-token", token)
            .body(Body::empty())
            .unwrap()
    }

    async fn ask(&self, query: &str) -> Response {
        self.service().oneshot(self.request(query)).await.unwrap()
    }

    /// The refusal `query` is answered with, as its status and problem type.
    async fn refusal(&self, query: &str) -> (StatusCode, String) {
        refusal(self.ask(query).await).await
    }

    fn make_registration_unreadable(&self) {
        self.db.call(|db| {
            db.conn
                .execute(
                    "UPDATE canopy_registration SET device_key_ciphertext = x'00'",
                    [],
                )
                .unwrap();
        });
    }
}

async fn body_of(response: Response) -> Vec<u8> {
    axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

async fn refusal(response: Response) -> (StatusCode, String) {
    let status = response.status();
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    let body: serde_json::Value = serde_json::from_slice(&body_of(response).await).unwrap();
    assert_eq!(body["status"], status.as_u16(), "{body}");
    assert!(
        body["detail"].as_str().is_some_and(|d| !d.is_empty()),
        "{body}"
    );
    (status, body["type"].as_str().unwrap().to_owned())
}

fn refused(status: StatusCode, kind: &str) -> (StatusCode, String) {
    (status, kind.to_owned())
}

// spec: META#identity-tokens
#[tokio::test]
async fn a_token_canopy_issues_is_answered_bare_and_uncached() {
    let rig = Rig::new(issuing()).await;
    let response = rig.ask("?audience=%20https://relying.example%20").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(body_of(response).await, TOKEN.as_bytes());

    let sent = rig.canopy.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, "/identity-tokens");
    let body: serde_json::Value = serde_json::from_slice(&sent[0].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "audience": "https://relying.example",
            "application_type": "tamanu-central",
            "application_key": "demo",
        }),
        "the audience is sent trimmed, with the app's Canopy type and its name as the key"
    );
}

// spec: META#identity-tokens
#[tokio::test]
async fn the_audience_is_percent_decoded_with_a_plus_kept_as_it_is() {
    let rig = Rig::new(issuing()).await;
    for query in [
        "?other=x&audience=https://rp.example/a+b%2Fc",
        "?audience=https%3A%2F%2Frp.example%2Fa%2Bb/c",
    ] {
        assert_eq!(rig.ask(query).await.status(), StatusCode::OK);
    }
    let audiences: Vec<_> = rig
        .canopy
        .requests()
        .iter()
        .map(|sent| {
            serde_json::from_slice::<serde_json::Value>(&sent.body).unwrap()["audience"].clone()
        })
        .collect();
    assert_eq!(audiences, ["https://rp.example/a+b/c"; 2]);
}

// spec: META#identity-tokens
#[tokio::test]
async fn each_request_obtains_a_new_token() {
    let rig = Rig::new(issuing()).await;
    for _ in 0..3 {
        assert_eq!(rig.ask("?audience=a").await.status(), StatusCode::OK);
    }
    assert_eq!(rig.canopy.seen().len(), 3);
}

// spec: META#identity-token-refusals
#[tokio::test]
async fn a_missing_or_blank_audience_is_refused() {
    let rig = Rig::new(issuing()).await;
    for query in ["", "?", "?audience=", "?audience=%20%09", "?other=a"] {
        assert_eq!(
            rig.refusal(query).await,
            refused(StatusCode::BAD_REQUEST, "/errors/audience-missing"),
            "{query:?}"
        );
    }
    assert!(rig.canopy.seen().is_empty());
}

// spec: META#identity-token-refusals
#[tokio::test]
async fn the_conditions_are_checked_in_order() {
    let rig = Rig::new(issuing()).await;
    rig.make_registration_unreadable();
    rig.link.reload_for_tests().await;

    rig.set_caller(app_caller(None, None));
    assert_eq!(
        rig.refusal("").await,
        refused(StatusCode::BAD_REQUEST, "/errors/audience-missing")
    );
    assert_eq!(
        rig.refusal("?audience=a").await,
        refused(
            StatusCode::FORBIDDEN,
            "/errors/identity-tokens-not-declared"
        )
    );

    rig.set_caller(app_caller(audiences(&["a"]), None));
    assert_eq!(
        rig.refusal("?audience=b").await,
        refused(StatusCode::FORBIDDEN, "/errors/audience-not-declared")
    );
    assert_eq!(
        rig.refusal("?audience=%20a%20").await,
        refused(StatusCode::FORBIDDEN, "/errors/not-relying-on-canopy"),
        "the audience is matched trimmed"
    );

    rig.set_caller(app_caller(audiences(&["a"]), Some("tamanu-central")));
    assert_eq!(
        rig.refusal("?audience=a").await,
        refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "/errors/canopy-registration-unreadable"
        )
    );
    assert!(rig.canopy.seen().is_empty());
}

// spec: META#identity-token-refusals
// spec: META#callers
#[tokio::test]
async fn a_volume_shell_declares_no_identity_tokens() {
    let rig = Rig::new(issuing()).await;
    rig.set_caller(Caller { app: None });
    assert_eq!(
        rig.refusal("?audience=a").await,
        refused(
            StatusCode::FORBIDDEN,
            "/errors/identity-tokens-not-declared"
        )
    );
}

// spec: META#identity-token-refusals
#[tokio::test]
async fn a_host_not_enrolled_is_refused_without_contacting_canopy() {
    let rig = Rig::not_enrolled(issuing(), QUOTA, CANOPY_TIMEOUT);
    assert_eq!(
        rig.refusal("?audience=a").await,
        refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "/errors/canopy-not-enrolled"
        )
    );
    assert!(rig.canopy.seen().is_empty());
}

// spec: META#identity-token-refusals
#[tokio::test]
async fn an_app_asking_too_fast_is_refused_with_when_to_ask_again() {
    let rig = Rig::with_limits(
        issuing(),
        Quota::per_hour(NonZeroU32::new(1).unwrap()),
        CANOPY_TIMEOUT,
    )
    .await;
    assert_eq!(rig.ask("?audience=a").await.status(), StatusCode::OK);
    let response = rig.ask("?audience=a").await;
    let retry_after: u64 = response.headers()[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=3600).contains(&retry_after), "{retry_after}");
    assert_eq!(
        refusal(response).await,
        refused(StatusCode::TOO_MANY_REQUESTS, "/errors/rate-limited")
    );
    assert_eq!(rig.canopy.seen().len(), 1);

    rig.set_caller(Caller {
        app: Some(AppCaller {
            name: AppName::new_unchecked("other"),
            pod: web_pod(),
            canopy_oidc: Some(CanopyOidc::Any),
            reports_checks: false,
            canopy_type: Some("tamanu-facility".to_owned()),
        }),
    });
    assert_eq!(
        rig.ask("?audience=a").await.status(),
        StatusCode::OK,
        "each app has a rate of its own"
    );
}

// spec: META#identity-tokens
// spec: META#identity-token-refusals
#[tokio::test]
async fn requests_refused_before_canopy_do_not_count_towards_the_rate() {
    let rig = Rig::with_limits(
        issuing(),
        Quota::per_hour(NonZeroU32::new(1).unwrap()),
        CANOPY_TIMEOUT,
    )
    .await;
    rig.set_caller(app_caller(audiences(&["a"]), Some("tamanu-central")));
    for _ in 0..5 {
        assert_eq!(
            rig.refusal("?audience=b").await,
            refused(StatusCode::FORBIDDEN, "/errors/audience-not-declared")
        );
        assert_eq!(
            rig.refusal("?audience=").await,
            refused(StatusCode::BAD_REQUEST, "/errors/audience-missing")
        );
    }
    assert_eq!(rig.ask("?audience=a").await.status(), StatusCode::OK);
    assert_eq!(
        rig.refusal("?audience=a").await,
        refused(StatusCode::TOO_MANY_REQUESTS, "/errors/rate-limited")
    );
}

// spec: META#identity-tokens
// spec: META#identity-token-refusals
#[tokio::test]
async fn canopy_not_answering_in_time_is_refused_as_unreachable() {
    let rig = Rig::with_limits(
        FakeCanopy::holding(|_| Ok((200, issued()))),
        QUOTA,
        Duration::from_millis(50),
    )
    .await;
    assert_eq!(
        rig.refusal("?audience=a").await,
        refused(StatusCode::GATEWAY_TIMEOUT, "/errors/canopy-unreachable")
    );
    assert_eq!(rig.canopy.seen().len(), 1, "the request was sent");
}

// spec: META#identity-token-refusals
#[tokio::test]
async fn canopy_not_answering_at_all_is_refused_as_unreachable() {
    let rig = Rig::new(FakeCanopy::answering(|_| {
        Err("connection refused".to_owned())
    }))
    .await;
    assert_eq!(
        rig.refusal("?audience=a").await,
        refused(StatusCode::GATEWAY_TIMEOUT, "/errors/canopy-unreachable")
    );
}

// spec: META#identity-token-refusals
// spec: CNPY#deregistration
#[tokio::test]
async fn a_request_a_deregistration_cancels_is_refused_as_not_enrolled() {
    let rig = Rig::new(FakeCanopy::holding(|_| Ok((200, issued())))).await;
    let asked = tokio::spawn(rig.service().oneshot(rig.request("?audience=a")));
    while rig.canopy.seen().is_empty() {
        tokio::task::yield_now().await;
    }
    rig.link.unenrol().await.unwrap();
    rig.canopy.release();
    let response = asked.await.unwrap().unwrap();
    assert_eq!(
        refusal(response).await,
        refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "/errors/canopy-not-enrolled"
        )
    );
}

// spec: META#identity-token-refusals
#[tokio::test]
async fn canopy_s_refusal_is_passed_through_as_it_came() {
    let problem = br#"{"type":"/errors/audience-not-granted","title":"Audience not granted","status":403,"detail":"ask the operator"}"#;
    let rig = Rig::new(FakeCanopy::answering(|_| Ok((403, problem.to_vec())))).await;
    let response = rig.ask("?audience=a").await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    assert_eq!(body_of(response).await, problem);

    let rig = Rig::new(FakeCanopy::answering(|_| Ok((404, b"{}".to_vec())))).await;
    let response = rig.ask("?audience=a").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_of(response).await, b"{}");
}

// spec: META#identity-token-refusals
#[tokio::test]
async fn a_refusal_without_problem_details_is_refused_as_unreadable() {
    for body in [&b"<html>Forbidden</html>"[..], b"", b"[]"] {
        let rig = Rig::new(FakeCanopy::answering(move |_| Ok((403, body.to_vec())))).await;
        assert_eq!(
            rig.refusal("?audience=a").await,
            refused(StatusCode::BAD_GATEWAY, "/errors/canopy-answer-unreadable")
        );
    }
}
