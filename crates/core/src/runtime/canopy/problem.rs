//! Canopy's error answers: a status, and a problem-details body naming the
//! cause.

use serde_json::Value;

use super::tidy;

/// Where Canopy names the cause of a problem.
///
/// The `type` of a problem document from Canopy is a URI reference under this,
/// so the whole reference identifies the cause. Matching the last path segment
/// instead would read `https://gateway.example/errors/conflict` from something
/// on the relay path as Canopy's own word, and a refusal is the one answer that
/// stops the runtime asking.
const CANOPY_CAUSE: &str = "/errors/";

/// What an error answer says, tidied for a fault, a log line and the
/// operator's view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    pub status: u16,
    /// The cause Canopy named, when the body is Canopy's problem document.
    pub cause: Option<String>,
    /// The problem's detail, or its cause, when the body gave either.
    pub detail: Option<String>,
}

impl Problem {
    pub(crate) fn read(status: u16, body: &str) -> Self {
        let problem: Option<Value> = serde_json::from_str(body).ok();
        let cause = problem
            .as_ref()
            .and_then(|p| p.get("type"))
            .and_then(Value::as_str)
            .and_then(|t| t.strip_prefix(CANOPY_CAUSE))
            .map(tidy);
        let detail = problem
            .as_ref()
            .and_then(|p| p.get("detail"))
            .and_then(Value::as_str)
            .map(tidy)
            .or_else(|| cause.clone());
        Self {
            status,
            cause,
            detail,
        }
    }

    /// What the problem says, or its status when it says nothing.
    pub(crate) fn reason(&self) -> String {
        self.detail
            .clone()
            .unwrap_or_else(|| format!("Canopy answered {}", self.status))
    }

    /// The reason recorded for an answer that is neither an acceptance nor a
    /// refusal: the status, with what the problem says.
    pub(crate) fn unavailable_reason(&self) -> String {
        match &self.detail {
            Some(detail) => format!("Canopy answered {}: {detail}", self.status),
            None => format!("Canopy answered {}", self.status),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_cause_under_canopys_own_errors_is_read() {
        let own = Problem::read(403, r#"{"type":"/errors/dns-name-denied","detail":"no"}"#);
        assert_eq!(own.cause.as_deref(), Some("dns-name-denied"));
        assert_eq!(own.detail.as_deref(), Some("no"));
        let foreign = Problem::read(409, r#"{"type":"https://gateway.example/errors/conflict"}"#);
        assert_eq!(foreign.cause, None);
        assert_eq!(foreign.detail, None);
        assert_eq!(foreign.reason(), "Canopy answered 409");
    }

    #[test]
    fn a_body_saying_nothing_gives_the_status_once() {
        let bare = Problem::read(403, "not json");
        assert_eq!(bare.unavailable_reason(), "Canopy answered 403");
        let said = Problem::read(500, r#"{"detail":"database down"}"#);
        assert_eq!(
            said.unavailable_reason(),
            "Canopy answered 500: database down"
        );
    }
}
