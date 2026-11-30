//! The request and reply handling shared by the methods the web interface
//! answers itself, rather than relaying to the daemon.

use seedling_protocol::error::{ErrorCode, OiError};
use serde_json::{Value, json};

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
