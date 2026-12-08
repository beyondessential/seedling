//! Canopy identity tokens, obtained for the pods that declare them.

use std::{num::NonZeroU32, sync::Arc, time::Duration};

use axum::{
    Extension,
    extract::{RawQuery, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use bestool_canopy::{CanopyClient, Error, schema::IdentityTokenArgs};
use governor::{
    DefaultKeyedRateLimiter, Quota, RateLimiter,
    clock::{Clock as _, DefaultClock},
};
use percent_encoding::percent_decode_str;
use seedling_protocol::names::AppName;

use super::{
    callers::{AppCaller, Caller},
    problem::Problem,
};
use crate::{
    defs::pod::CanopyOidc,
    runtime::canopy::link::{CanopyError, CanopyLink},
};

/// The path a caller obtains an identity token at.
pub const IDENTITY_TOKEN_PATH: &str = "/identity-token";

/// How long the runtime waits for Canopy to answer a token request.
const CANOPY_TIMEOUT: Duration = Duration::from_secs(10);

/// How fast each app's token requests may go to Canopy: up to 60 at once,
/// and one a second after that. A pod asks once for each token it uses, and a
/// token lasts minutes, so no app asking as it should comes near it.
const QUOTA: Quota = Quota::per_minute(NonZeroU32::new(60).unwrap());

/// Obtains identity tokens from Canopy, at a limited rate for each app.
#[derive(Clone)]
pub struct IdentityTokens {
    canopy: Arc<CanopyLink>,
    limiter: Arc<DefaultKeyedRateLimiter<AppName>>,
    timeout: Duration,
}

impl IdentityTokens {
    pub fn new(canopy: Arc<CanopyLink>) -> Self {
        Self::with_limits(canopy, QUOTA, CANOPY_TIMEOUT)
    }

    fn with_limits(canopy: Arc<CanopyLink>, quota: Quota, timeout: Duration) -> Self {
        Self {
            canopy,
            limiter: Arc::new(RateLimiter::keyed(quota)),
            timeout,
        }
    }
}

/// `GET /identity-token?audience=<audience>`.
// spec: META#identity-tokens
// spec: META#identity-token-refusals
pub(super) async fn get_identity_token(
    State(tokens): State<IdentityTokens>,
    Extension(caller): Extension<Caller>,
    RawQuery(query): RawQuery,
) -> Response {
    match obtain(&tokens, caller, query.as_deref().unwrap_or("")).await {
        Ok(token) => (
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
            token,
        )
            .into_response(),
        Err(refusal) => refusal,
    }
}

/// The token Canopy issues for the caller, or the refusal to answer with.
async fn obtain(tokens: &IdentityTokens, caller: Caller, query: &str) -> Result<String, Response> {
    // spec: META#identity-tokens
    let audience = audience_in(query);
    // spec: META#identity-token-refusals
    let Some(audience) = audience else {
        return Err(Problem::new(
            StatusCode::BAD_REQUEST,
            "/errors/audience-missing",
            "Audience missing",
            "Name the relying party the token is for in the audience query parameter, as in \
             /identity-token?audience=https://example.org.",
        )
        .into_response());
    };

    // spec: META#identity-token-refusals
    let Some(AppCaller {
        name: app,
        canopy_oidc: Some(declared),
        canopy_type,
        ..
    }) = caller.app
    else {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "/errors/identity-tokens-not-declared",
            "Identity tokens not declared",
            "The calling pod does not declare identity tokens. Declare them on the pod in the \
             app's definition with pod.canopy_oidc().",
        )
        .into_response());
    };
    // spec: META#identity-token-refusals
    if let CanopyOidc::Audiences(audiences) = &declared
        && !audiences.contains(&audience)
    {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "/errors/audience-not-declared",
            "Audience not declared",
            format!(
                "The calling pod declares identity tokens only for other audiences than \
                 {audience:?}. Ask for an audience the pod lists, or add it to the pod's \
                 pod.canopy_oidc() list."
            ),
        )
        .into_response());
    }
    // spec: META#identity-token-refusals
    let Some(canopy_type) = canopy_type else {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "/errors/not-relying-on-canopy",
            "Not relying on Canopy",
            "The calling app's definition declares no Canopy application type. Declare one \
             with app.canopy_type().",
        )
        .into_response());
    };

    // spec: META#identity-token-refusals
    let session = match tokens.canopy.session() {
        Ok(session) => session,
        Err(CanopyError::NotEnrolled) => return Err(not_enrolled()),
        Err(e) => {
            tracing::warn!(%app, "cannot obtain an identity token: {e}");
            return Err(Problem::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "/errors/canopy-registration-unreadable",
                "Canopy registration unreadable",
                "The runtime cannot read its Canopy registration, so it can obtain no token. \
                 Try again later; the host's operator is told of the fault.",
            )
            .into_response());
        }
    };

    // spec: META#identity-tokens
    // spec: META#identity-token-refusals
    // Only a request about to go to Canopy counts towards the app's rate.
    if let Err(not_until) = tokens.limiter.check_key(&app) {
        let wait = not_until.wait_time_from(DefaultClock::default().now());
        let retry_after = (wait.as_secs() + u64::from(wait.subsec_nanos() > 0)).max(1);
        return Err(Problem::new(
            StatusCode::TOO_MANY_REQUESTS,
            "/errors/rate-limited",
            "Rate limited",
            format!(
                "The app asks for identity tokens faster than the runtime accepts. Wait \
                 {retry_after} seconds before asking again, and reuse each token until it \
                 nears its expiry."
            ),
        )
        .with_header(header::RETRY_AFTER, HeaderValue::from(retry_after))
        .into_response());
    }

    // spec: META#identity-tokens
    let args = IdentityTokenArgs::builder()
        .audience(audience)
        .application_type(canopy_type.into())
        .application_key(app.to_string())
        .build();
    let client = CanopyClient::new(session.clone());
    let answer = match tokio::time::timeout(tokens.timeout, client.identity_tokens(&args)).await {
        Ok(answer) => answer,
        Err(_) => {
            tracing::warn!(%app, timeout = ?tokens.timeout, "Canopy did not answer an identity token request in time");
            return Err(canopy_unreachable(format!(
                "Canopy did not answer within {} seconds. Try again later.",
                tokens.timeout.as_secs()
            )));
        }
    };
    match answer {
        Ok(issued) => Ok(issued.token),
        // spec: META#identity-token-refusals
        Err(Error::Http(refused)) if is_problem_details(&refused.body) => Err((
            refused.status,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/problem+json"),
            )],
            refused.body,
        )
            .into_response()),
        // spec: META#identity-token-refusals
        Err(Error::Http(refused)) => {
            tracing::warn!(%app, status = %refused.status, body = %refused.body_text(), "Canopy refused an identity token request without problem details");
            Err(answer_unreadable())
        }
        // spec: META#identity-token-refusals
        // A deregistration cancels every request in flight under the
        // registration it discards.
        Err(Error::Transport(_)) if !session.active().is_current() => Err(not_enrolled()),
        Err(Error::Transport(e)) => {
            tracing::warn!(%app, "Canopy could not be reached for an identity token: {e}");
            Err(canopy_unreachable(
                "Canopy could not be reached. Try again later.".to_owned(),
            ))
        }
        Err(e) => {
            tracing::warn!(%app, "Canopy's answer to an identity token request cannot be read: {e}");
            Err(answer_unreadable())
        }
    }
}

/// Whether `body` is a problem details document: a JSON object, all of whose
/// members are optional.
fn is_problem_details(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(body).is_ok()
}

fn answer_unreadable() -> Response {
    Problem::new(
        StatusCode::BAD_GATEWAY,
        "/errors/canopy-answer-unreadable",
        "Canopy answer unreadable",
        "Canopy answered with neither a token nor a refusal the runtime can pass on. Try again \
         later; if it persists, the host's operator can look into the runtime's log.",
    )
    .into_response()
}

/// The audience the query names, trimmed, if it names one that is not blank.
/// The query is percent-decoded alone, so a `+`, which a URI may hold, stays
/// as it is rather than becoming a space.
fn audience_in(query: &str) -> Option<String> {
    let decode = |part: &str| percent_decode_str(part).decode_utf8_lossy().into_owned();
    query
        .split('&')
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
        .find(|(name, _)| decode(name) == "audience")
        .map(|(_, audience)| decode(audience).trim().to_owned())
        .filter(|audience| !audience.is_empty())
}

fn not_enrolled() -> Response {
    Problem::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "/errors/canopy-not-enrolled",
        "Not enrolled in Canopy",
        "The host is not enrolled in Canopy, so it can obtain no token. Try again once the \
         host's operator has enrolled it.",
    )
    .into_response()
}

fn canopy_unreachable(detail: String) -> Response {
    Problem::new(
        StatusCode::GATEWAY_TIMEOUT,
        "/errors/canopy-unreachable",
        "Canopy unreachable",
        detail,
    )
    .into_response()
}

#[cfg(test)]
mod tests;
