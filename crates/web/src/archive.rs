//! Reading a definition archive, for the console to send its files as a
//! definition.

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use seedling_bundle::Bundle;
use seedling_protocol::error::{ErrorCode, OiError};
use serde_json::{Value, json};

use crate::own_method::{reply, string_param};

/// The response to an `/archive/unpack` request line, as one JSON object.
// spec: WEB#definition-archives
pub fn unpack(line: &[u8]) -> Value {
    reply(read(line))
}

// spec: WEB#definition-archives
fn read(line: &[u8]) -> Result<Value, OiError> {
    let encoded = string_param(line, "archive")?;
    let bytes = BASE64.decode(encoded).map_err(|e| {
        OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("`archive` is not base64: {e}"),
        )
    })?;
    // The reader the server decodes a fetched definition's layer with.
    let bundle = Bundle::from_tar_gz(&bytes)
        .map_err(|e| OiError::new(ErrorCode::BundleInvalid, e.to_string()))?;
    Ok(json!({ "bundle": bundle.to_wire() }))
}

#[cfg(test)]
mod tests;
