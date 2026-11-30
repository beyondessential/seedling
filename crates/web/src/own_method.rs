//! The request and reply handling shared by the methods the web interface
//! answers itself, rather than relaying to the daemon.

use std::time::Duration;

use seedling_protocol::error::{ErrorCode, OiError};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt as _};

/// The most a request may send after its request line, which an answered
/// request has no use for.
const TRAILING_LIMIT: u64 = 64 * 1024;

/// How long a client may take to finish sending its request.
const FINISH_TIMEOUT: Duration = Duration::from_secs(10);

/// Read what remains of a request after its line, up to its end, before the
/// request is answered.
///
/// Dropping the receive side of a stream the client has not finished
/// sending on stops the client's sending, and a client waiting for its
/// request to close takes that as a failed request. A client sending more
/// than it should, or not finishing, is not waited on past a bound.
pub async fn finish_request(remaining: &mut (impl AsyncRead + Unpin)) {
    let mut sink = tokio::io::sink();
    let mut bounded = remaining.take(TRAILING_LIMIT);
    let _ = tokio::time::timeout(FINISH_TIMEOUT, tokio::io::copy(&mut bounded, &mut sink)).await;
}

/// The string parameter `name` of a request line, refused with
/// `requirements_invalid` when the line is not JSON or the parameter is
/// missing or not a string.
// spec: WEB#request-relay
pub fn string_param(line: &[u8], name: &str) -> Result<String, OiError> {
    let invalid = |message: String| OiError::new(ErrorCode::RequirementsInvalid, message);
    let request: Value = serde_json::from_slice(line)
        .map_err(|e| invalid(format!("the request is not valid JSON: {e}")))?;
    request
        .get("params")
        .and_then(|p| p.get(name))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| invalid(format!("`{name}` is required and must be a string")))
}

/// The reply to a request, as one JSON object: its `result`, or its `error`
/// with the code and message.
// spec: WIRE#error-codes
pub fn reply(outcome: Result<Value, OiError>) -> Value {
    match outcome {
        Ok(result) => json!({ "result": result }),
        Err(e) => json!({
            "error": { "code": e.code.wire_name(), "message": e.message }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_string_param_is_read_from_the_request_params() {
        let line = br#"{"method":"/x","params":{"url":"u"}}"#;
        assert_eq!(string_param(line, "url").unwrap(), "u");
    }

    #[test]
    fn a_bad_line_or_param_is_refused_as_invalid_requirements() {
        for line in [
            &b"not json"[..],
            br#"{"method":"/x","params":{}}"#,
            br#"{"method":"/x","params":{"url":1}}"#,
        ] {
            let e = string_param(line, "url").unwrap_err();
            assert_eq!(e.code.wire_name(), "requirements_invalid");
        }
    }

    #[tokio::test]
    async fn a_finished_request_is_read_to_its_end() {
        let mut rest = &b"trailing"[..];
        finish_request(&mut rest).await;
        assert!(rest.is_empty());
    }

    #[test]
    fn a_reply_carries_the_result_or_the_error() {
        assert_eq!(
            reply(Ok(json!({ "a": 1 }))),
            json!({ "result": { "a": 1 } })
        );
        assert_eq!(
            reply(Err(OiError::new(ErrorCode::FetchFailed, "down"))),
            json!({ "error": { "code": "fetch_failed", "message": "down" } })
        );
    }
}
