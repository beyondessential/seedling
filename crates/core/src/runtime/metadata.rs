//! The HTTP service the runtime serves to pods at the metadata endpoint.
//!
//! Every request passes the checks every request is checked against, in
//! order, before its handler runs: one carrying a `Forwarded` or
//! `X-Forwarded-For` header is refused, then one for a path the endpoint
//! does not serve, then one for a method its path is not served under, then
//! one without a valid session token, except a request for a session, then
//! one whose caller cannot be determined or is not known. Each handler then
//! checks the conditions of its own path.

use std::{
    net::{Ipv6Addr, SocketAddr},
    sync::Arc,
};

use axum::{
    Router,
    extract::{ConnectInfo, FromRef, MatchedPath, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use ipnet::Ipv6Net;

use self::{
    callers::{Caller, Callers, Lookup},
    check_reports::{CHECKS_PATH, CheckReports},
    identity_tokens::{IDENTITY_TOKEN_PATH, IdentityTokens},
    problem::Problem,
    sessions::{Sessions, pod_network_of},
};

pub mod callers;
pub mod check_reports;
pub mod connections;
pub mod identity_tokens;
pub mod listener;
pub mod problem;
pub mod sessions;

/// The path a caller obtains a session token at.
pub const SESSION_PATH: &str = "/session";

/// Where a request to the endpoint came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    /// The connection's source address.
    pub address: Ipv6Addr,
    /// The pod network the source address lies in.
    pub network: Ipv6Net,
}

impl Peer {
    fn of(addr: SocketAddr) -> Self {
        let address = match addr {
            SocketAddr::V6(addr) => *addr.ip(),
            // The listener takes IPv6 alone, so this lies in no pod network.
            SocketAddr::V4(addr) => addr.ip().to_ipv6_mapped(),
        };
        Self {
            address,
            network: pod_network_of(address),
        }
    }
}

/// What the endpoint's handlers share.
pub struct ServiceState<C> {
    pub sessions: Sessions,
    pub callers: Arc<C>,
}

impl<C> Clone for ServiceState<C> {
    fn clone(&self) -> Self {
        Self {
            sessions: self.sessions.clone(),
            callers: Arc::clone(&self.callers),
        }
    }
}

impl<C> FromRef<ServiceState<C>> for Sessions {
    fn from_ref(state: &ServiceState<C>) -> Self {
        state.sessions.clone()
    }
}

/// The endpoint's service, obtaining identity tokens through `tokens` and
/// recording check reports through `reports`, to be
/// served with the connection's peer address as [`ConnectInfo`].
pub fn service<C: Callers<Caller = Caller>>(
    state: ServiceState<C>,
    tokens: IdentityTokens,
    reports: CheckReports,
) -> Router {
    checked(
        Router::new()
            .route(SESSION_PATH, put(sessions::put_session))
            .route(
                IDENTITY_TOKEN_PATH,
                get(identity_tokens::get_identity_token).with_state(tokens),
            )
            .route(
                CHECKS_PATH,
                put(check_reports::put_checks).with_state(reports),
            ),
        state,
    )
}

/// `routes`, each request for which is first checked against the conditions
/// every request is checked against.
// spec: META#requests
fn checked<C: Callers>(routes: Router<ServiceState<C>>, state: ServiceState<C>) -> Router {
    routes
        .route_layer(middleware::from_fn_with_state(state.clone(), admit::<C>))
        // Set after the layer, the fallback takes the place of the layered
        // one, so a path served under another method is refused before
        // `admit` checks the session and the caller.
        .method_not_allowed_fallback(method_not_allowed)
        .fallback(not_found)
        .layer(middleware::from_fn(refuse_forwarded))
        .with_state(state)
}

/// Refuses a request a proxy forwarded, ahead of every other check.
// spec: META#requests
async fn refuse_forwarded(request: Request, next: Next) -> Response {
    let headers = request.headers();
    if headers.contains_key(header::FORWARDED) || headers.contains_key("x-forwarded-for") {
        return Problem::new(
            StatusCode::FORBIDDEN,
            "/errors/forwarded",
            "Forwarded request",
            "The metadata endpoint serves only requests made directly from a pod. Make the \
             request from the container itself, without a proxy.",
        )
        .into_response();
    }
    next.run(request).await
}

// spec: META#requests
async fn not_found() -> Problem {
    Problem::new(
        StatusCode::NOT_FOUND,
        "/errors/not-found",
        "Not found",
        "The metadata endpoint serves no such path. Check the path against the documentation \
         of the metadata endpoint.",
    )
}

/// Axum adds the `Allow` header naming the methods the path is served under.
// spec: META#requests
async fn method_not_allowed() -> Problem {
    Problem::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "/errors/method-not-allowed",
        "Method not allowed",
        "The path is not served under this method. Use one of the methods the Allow header \
         names.",
    )
}

/// Checks the session and the caller of a request for a path the endpoint
/// serves, under a method it is served under, and hands the handler the
/// caller found.
// spec: META#requests
async fn admit<C: Callers>(
    State(state): State<ServiceState<C>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut request: Request,
    next: Next,
) -> Response {
    let peer = Peer::of(peer);
    let for_session = request
        .extensions()
        .get::<MatchedPath>()
        .is_some_and(|path| path.as_str() == SESSION_PATH);
    if !for_session && !state.sessions.admits(request.headers(), &peer.network) {
        return Problem::new(
            StatusCode::UNAUTHORIZED,
            "/errors/session-required",
            "Session required",
            format!(
                "Obtain a session token with PUT {SESSION_PATH}, then present it in the \
                 Metadata-Token header."
            ),
        )
        .with_header(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Metadata-Token"),
        )
        .into_response();
    }
    match state.callers.lookup(peer.address).await {
        Lookup::Found(caller) => {
            request.extensions_mut().insert(peer);
            request.extensions_mut().insert(caller);
            next.run(request).await
        }
        Lookup::Unknown => Problem::new(
            StatusCode::FORBIDDEN,
            "/errors/caller-unknown",
            "Caller unknown",
            "The connection belongs to no pod of a registered app and no live shell session. \
             Make the request from a pod's container.",
        )
        .into_response(),
        Lookup::Undetermined(reason) => {
            tracing::warn!(source = %peer.address, %reason, "could not tell which pod is calling the metadata endpoint");
            Problem::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "/errors/caller-undetermined",
                "Caller undetermined",
                "The runtime could not tell which pod the connection belongs to. Try again \
                 shortly.",
            )
            .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        Extension,
        body::Body,
        extract::connect_info::MockConnectInfo,
        http::{Method, header::HeaderName},
        routing::get,
    };
    use parking_lot::Mutex;
    use tower::ServiceExt as _;

    use super::{sessions::tests::manual_clock, *};

    /// Callers a test sets the answer of, recording each source looked up.
    struct FakeCallers {
        answer: Mutex<Lookup<&'static str>>,
        looked_up: Mutex<Vec<Ipv6Addr>>,
    }

    impl Callers for FakeCallers {
        type Caller = &'static str;

        async fn lookup(&self, source: Ipv6Addr) -> Lookup<&'static str> {
            self.looked_up.lock().push(source);
            self.answer.lock().clone()
        }
    }

    /// A path served beside the session path, as a path needing a session.
    const GUARDED: &str = "/guarded";

    /// Answers with the caller the checks found.
    async fn guarded(Extension(caller): Extension<&'static str>) -> String {
        caller.to_owned()
    }

    const CALLER: &str = "[fd5e:1:2:301::5]:40000";
    const OTHER_NETWORK: &str = "[fd5e:1:2:302::5]:40000";

    struct Rig {
        sessions: Sessions,
        callers: Arc<FakeCallers>,
    }

    impl Rig {
        fn new() -> Self {
            let (clock, _) = manual_clock(1_000);
            Self {
                sessions: Sessions::new([3; 32], clock),
                callers: Arc::new(FakeCallers {
                    answer: Mutex::new(Lookup::Found("web")),
                    looked_up: Mutex::new(Vec::new()),
                }),
            }
        }

        fn answer(&self, lookup: Lookup<&'static str>) {
            *self.callers.answer.lock() = lookup;
        }

        fn token(&self) -> String {
            self.sessions
                .mint(&Peer::of(CALLER.parse().unwrap()).network, 60)
        }

        async fn send(
            &self,
            from: &str,
            method: Method,
            path: &str,
            headers: &[(&str, &str)],
        ) -> Response {
            let mut request = Request::builder().method(method).uri(path);
            for (name, value) in headers {
                request = request.header(HeaderName::from_bytes(name.as_bytes()).unwrap(), *value);
            }
            let state = ServiceState {
                sessions: self.sessions.clone(),
                callers: Arc::clone(&self.callers),
            };
            let routes = Router::new()
                .route(SESSION_PATH, put(sessions::put_session))
                .route(GUARDED, get(guarded));
            let service =
                checked(routes, state).layer(MockConnectInfo(from.parse::<SocketAddr>().unwrap()));
            service
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap()
        }
    }

    async fn problem_type(response: Response) -> (StatusCode, String) {
        let status = response.status();
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["status"], status.as_u16());
        assert!(
            body["detail"].as_str().is_some_and(|d| !d.is_empty()),
            "{body}"
        );
        (status, body["type"].as_str().unwrap().to_owned())
    }

    // spec: META#requests
    #[tokio::test]
    async fn a_forwarded_request_is_refused_before_anything_else() {
        let rig = Rig::new();
        for header in ["forwarded", "x-forwarded-for"] {
            for (method, path) in [
                (Method::PUT, SESSION_PATH),
                (Method::GET, SESSION_PATH),
                (Method::GET, "/nowhere"),
            ] {
                let response = rig
                    .send(CALLER, method, path, &[(header, "for=192.0.2.1")])
                    .await;
                assert_eq!(
                    problem_type(response).await,
                    (StatusCode::FORBIDDEN, "/errors/forwarded".to_owned())
                );
            }
        }
        assert!(rig.callers.looked_up.lock().is_empty());
    }

    // spec: META#requests
    #[tokio::test]
    async fn an_unknown_path_is_not_found_before_the_session_is_checked() {
        let rig = Rig::new();
        let response = rig.send(CALLER, Method::GET, "/nowhere", &[]).await;
        assert_eq!(
            problem_type(response).await,
            (StatusCode::NOT_FOUND, "/errors/not-found".to_owned())
        );
    }

    // spec: META#requests
    #[tokio::test]
    async fn another_method_is_refused_with_the_methods_the_path_is_served_under() {
        let rig = Rig::new();
        let response = rig.send(CALLER, Method::GET, SESSION_PATH, &[]).await;
        assert_eq!(response.headers()[header::ALLOW], "PUT");
        assert_eq!(
            problem_type(response).await,
            (
                StatusCode::METHOD_NOT_ALLOWED,
                "/errors/method-not-allowed".to_owned()
            )
        );
    }

    // spec: META#requests
    #[tokio::test]
    async fn another_method_is_refused_before_the_session_and_caller_are_checked() {
        let rig = Rig::new();
        rig.answer(Lookup::Unknown);
        for (method, path, allow) in [
            (Method::GET, SESSION_PATH, "PUT"),
            (Method::PUT, GUARDED, "GET,HEAD"),
        ] {
            let response = rig.send(CALLER, method, path, &[]).await;
            assert_eq!(response.headers()[header::ALLOW], allow);
            assert_eq!(
                problem_type(response).await,
                (
                    StatusCode::METHOD_NOT_ALLOWED,
                    "/errors/method-not-allowed".to_owned()
                )
            );
        }
        assert!(rig.callers.looked_up.lock().is_empty());
    }

    // spec: META#requests
    #[tokio::test]
    async fn a_session_is_obtained_without_one() {
        let rig = Rig::new();
        let response = rig
            .send(
                CALLER,
                Method::PUT,
                SESSION_PATH,
                &[("metadata-token-ttl", "60")],
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let token = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let token = std::str::from_utf8(&token).unwrap();
        let caller = Peer::of(CALLER.parse().unwrap());
        assert!(rig.sessions.is_valid(token, &caller.network));
        assert_eq!(*rig.callers.looked_up.lock(), [caller.address]);
    }

    // spec: META#sessions
    #[tokio::test]
    async fn a_session_lifetime_out_of_bounds_is_refused_after_the_caller_checks() {
        let rig = Rig::new();
        for ttl in [None, Some("0"), Some("21601"), Some("soon")] {
            let headers: Vec<_> = ttl
                .map(|ttl| ("metadata-token-ttl", ttl))
                .into_iter()
                .collect();
            let response = rig.send(CALLER, Method::PUT, SESSION_PATH, &headers).await;
            assert_eq!(
                problem_type(response).await,
                (
                    StatusCode::BAD_REQUEST,
                    "/errors/session-ttl-invalid".to_owned()
                ),
                "{ttl:?}"
            );
        }

        rig.answer(Lookup::Unknown);
        let response = rig.send(CALLER, Method::PUT, SESSION_PATH, &[]).await;
        assert_eq!(
            problem_type(response).await,
            (StatusCode::FORBIDDEN, "/errors/caller-unknown".to_owned()),
            "the caller is checked first"
        );
    }

    // spec: META#requests
    #[tokio::test]
    async fn a_request_with_no_valid_session_is_refused_before_the_caller_is_looked_up() {
        let rig = Rig::new();
        let token = rig.token();
        for headers in [
            vec![],
            vec![("metadata-token", "nonsense")],
            vec![("metadata-token", token.as_str())],
        ] {
            let from = if headers.is_empty() || headers[0].1 == "nonsense" {
                CALLER
            } else {
                OTHER_NETWORK
            };
            let response = rig.send(from, Method::GET, GUARDED, &headers).await;
            assert_eq!(
                response.headers()[header::WWW_AUTHENTICATE],
                "Metadata-Token"
            );
            assert_eq!(
                problem_type(response).await,
                (
                    StatusCode::UNAUTHORIZED,
                    "/errors/session-required".to_owned()
                ),
                "{headers:?} from {from}"
            );
        }
        assert!(rig.callers.looked_up.lock().is_empty());
    }

    // spec: META#requests
    #[tokio::test]
    async fn a_caller_with_a_session_is_found_or_refused_as_undetermined_or_unknown() {
        let rig = Rig::new();
        let token = rig.token();
        let headers = [("metadata-token", token.as_str())];

        let response = rig.send(CALLER, Method::GET, GUARDED, &headers).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&body[..], b"web", "the handler is handed the caller found");

        rig.answer(Lookup::Undetermined("the table is not built".to_owned()));
        let response = rig.send(CALLER, Method::GET, GUARDED, &headers).await;
        assert_eq!(
            problem_type(response).await,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "/errors/caller-undetermined".to_owned()
            )
        );

        rig.answer(Lookup::Unknown);
        let response = rig.send(CALLER, Method::GET, GUARDED, &headers).await;
        assert_eq!(
            problem_type(response).await,
            (StatusCode::FORBIDDEN, "/errors/caller-unknown".to_owned())
        );
    }
}
