//! Reading a definition archive, for the console to send its files as a
//! definition.

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use seedling_bundle::Bundle;
use seedling_protocol::error::{ErrorCode, OiError};
use serde_json::{Value, json};

/// The response to an `/archive/unpack` request line, as one JSON object.
// spec: WEB#definition-archives
pub fn unpack(line: &[u8]) -> Value {
    match read(line) {
        Ok(result) => json!({ "result": result }),
        Err(e) => json!({
            "error": { "code": e.code.wire_name(), "message": e.message }
        }),
    }
}

// spec: WEB#definition-archives
fn read(line: &[u8]) -> Result<Value, OiError> {
    let invalid = |message: String| OiError::new(ErrorCode::RequirementsInvalid, message);
    let request: Value = serde_json::from_slice(line)
        .map_err(|e| invalid(format!("the request is not valid JSON: {e}")))?;
    let encoded = request
        .get("params")
        .and_then(|p| p.get("archive"))
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("`archive` is required and must be a string".to_owned()))?;
    let bytes = BASE64
        .decode(encoded)
        .map_err(|e| invalid(format!("`archive` is not base64: {e}")))?;
    // The reader the server decodes a fetched definition's layer with.
    let bundle = Bundle::from_tar_gz(&bytes)
        .map_err(|e| OiError::new(ErrorCode::BundleInvalid, e.to_string()))?;
    Ok(json!({ "bundle": bundle.to_wire() }))
}

#[cfg(test)]
mod tests;
