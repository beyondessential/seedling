//! Name registrations sent to Canopy, and what its answers mean.

use std::net::IpAddr;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::runtime::canopy::{link::Session, problem::Problem, tidy};

/// Why a name registration produced no success answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayFailure {
    /// Canopy answered with an error status.
    Status { status: u16, body: String },
    /// No answer came back.
    Contact(String),
    /// An answer came back that could not be read, or the request could not
    /// be put together.
    Unreadable(String),
}

/// What a success answer says.
// spec: CDNS#answers
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Registered {
    /// Whether the addresses Canopy has published match those registered.
    pub published: bool,
}

/// Carries name registrations to Canopy.
pub trait NameRelay: Send + Sync {
    /// Register `name` at `addresses`, or withdraw it when they are empty.
    fn register(
        &self,
        name: &str,
        addresses: &[IpAddr],
        app_type: Option<&str>,
    ) -> impl Future<Output = Result<Registered, RelayFailure>> + Send;

    /// Cancelled once the registration the requests are made under is
    /// discarded, after which no answer is acted on.
    fn registration(&self) -> Option<CancellationToken> {
        None
    }
}

/// Name registrations over the runtime's Canopy link, under the registration
/// held when the relay was made.
pub struct CanopyNameRelay {
    session: Session,
}

impl CanopyNameRelay {
    pub fn new(session: Session) -> Self {
        Self { session }
    }
}

impl NameRelay for CanopyNameRelay {
    // spec: CDNS#requests
    async fn register(
        &self,
        name: &str,
        addresses: &[IpAddr],
        app_type: Option<&str>,
    ) -> Result<Registered, RelayFailure> {
        use bestool_canopy::{CanopyClient, Error, schema::RegisterNameArgs};

        let client = CanopyClient::new(self.session.clone());
        let args = RegisterNameArgs::builder()
            .name(name.to_owned())
            .addresses(addresses.iter().map(ToString::to_string).collect())
            .maybe_application_type(app_type.map(|t| t.to_owned().into()))
            .build();
        // spec: CDNS#answers
        // Read as only `published`, so an answer is not refused for lacking
        // what the runtime does not read.
        client
            .call_json::<_, Registered>(
                bestool_canopy::http::Method::POST,
                "/names/register",
                Some(&args),
            )
            .await
            .map_err(|e| match e {
                Error::Http(e) => RelayFailure::Status {
                    status: e.status.as_u16(),
                    body: e.body_text().into_owned(),
                },
                Error::Transport(e) => RelayFailure::Contact(e.to_string()),
                other => RelayFailure::Unreadable(other.to_string()),
            })
    }

    // spec: CDNS#registration-changes
    fn registration(&self) -> Option<CancellationToken> {
        Some(self.session.active().token().clone())
    }
}

/// What Canopy's answer to a name registration means.
// spec: CDNS#answers
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Accepted {
        published: bool,
    },
    /// `cause` is the problem type Canopy named.
    Refused {
        cause: String,
        reason: String,
    },
    /// `contact` says whether no answer came back at all.
    Unavailable {
        reason: String,
        contact: bool,
    },
}

/// Classify the outcome of a name registration.
// spec: CDNS#answers
pub fn classify(outcome: &Result<Registered, RelayFailure>) -> Answer {
    let (status, body) = match outcome {
        Ok(registered) => {
            return Answer::Accepted {
                published: registered.published,
            };
        }
        Err(RelayFailure::Contact(reason)) => {
            return Answer::Unavailable {
                reason: format!("Canopy could not be reached: {}", tidy(reason)),
                contact: true,
            };
        }
        Err(RelayFailure::Unreadable(reason)) => {
            return Answer::Unavailable {
                reason: format!("Canopy's answer could not be read: {}", tidy(reason)),
                contact: false,
            };
        }
        Err(RelayFailure::Status { status, body }) => (*status, body.as_str()),
    };
    let problem = Problem::read(status, body);
    let refused = matches!(
        (problem.status, problem.cause.as_deref()),
        (
            403,
            Some(
                "dns-name-denied"
                    | "dns-name-undeclared"
                    | "auth-insufficient-permissions"
                    | "name-not-entitled"
            )
        ) | (
            409,
            Some("dns-name-type-mismatch" | "name-management-paused" | "conflict")
        )
    );
    match (refused, problem.cause) {
        (true, Some(cause)) => Answer::Refused {
            cause,
            reason: problem.detail,
        },
        _ => Answer::Unavailable {
            reason: format!("Canopy answered {status}: {}", problem.detail),
            contact: false,
        },
    }
}

/// Whether a refusal also ends the hostname being an accepted name.
// spec: CDNS#answers
pub fn refusal_ends_accepted(cause: &str, withdrawal: bool) -> bool {
    match cause {
        "dns-name-denied" | "dns-name-undeclared" => true,
        "auth-insufficient-permissions" | "name-management-paused" => false,
        _ => withdrawal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(status: u16, cause: &str) -> Result<Registered, RelayFailure> {
        Err(RelayFailure::Status {
            status,
            body: format!(r#"{{"type":"/errors/{cause}","detail":"because"}}"#),
        })
    }

    fn refused(answer: &Answer) -> bool {
        matches!(answer, Answer::Refused { .. })
    }

    #[test]
    fn the_refusals_are_those_tabled_and_nothing_else() {
        for cause in [
            "dns-name-denied",
            "dns-name-undeclared",
            "auth-insufficient-permissions",
            "name-not-entitled",
        ] {
            assert!(refused(&classify(&status(403, cause))), "{cause}");
            assert!(!refused(&classify(&status(409, cause))), "{cause} on 409");
        }
        for cause in [
            "dns-name-type-mismatch",
            "name-management-paused",
            "conflict",
        ] {
            assert!(refused(&classify(&status(409, cause))), "{cause}");
            assert!(!refused(&classify(&status(403, cause))), "{cause} on 403");
        }
        assert!(!refused(&classify(&status(500, "conflict"))));
        assert!(!refused(&classify(&Err(RelayFailure::Status {
            status: 403,
            body: "not json".into()
        }))));
    }

    #[test]
    fn a_failure_to_make_contact_is_told_from_an_unreadable_answer() {
        assert!(matches!(
            classify(&Err(RelayFailure::Contact("timed out".into()))),
            Answer::Unavailable { contact: true, .. }
        ));
        assert!(matches!(
            classify(&Err(RelayFailure::Unreadable(
                "missing field `published`".into()
            ))),
            Answer::Unavailable { contact: false, .. }
        ));
        assert!(matches!(
            classify(&status(502, "bad-gateway")),
            Answer::Unavailable { contact: false, .. }
        ));
    }

    #[test]
    fn which_refusals_end_the_accepted_name() {
        assert!(refusal_ends_accepted("dns-name-denied", false));
        assert!(refusal_ends_accepted("dns-name-undeclared", false));
        assert!(!refusal_ends_accepted("conflict", false));
        assert!(refusal_ends_accepted("conflict", true));
        assert!(refusal_ends_accepted("dns-name-type-mismatch", true));
        assert!(!refusal_ends_accepted("name-management-paused", true));
        assert!(!refusal_ends_accepted(
            "auth-insufficient-permissions",
            true
        ));
    }
}
