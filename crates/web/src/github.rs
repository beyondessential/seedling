//! Downloading a folder of a GitHub repository, for the console to send as a
//! definition.

use seedling_bundle::{
    Bundle,
    source::github::{Github, GithubError, GithubUrl},
};
use seedling_protocol::error::{ErrorCode, OiError};
use serde_json::{Value, json};

/// The response to a `/github/folder` request line, as one JSON object.
// spec: WEB#github-folders
pub async fn folder(github: &Github, line: &[u8]) -> Value {
    match download(github, line).await {
        Ok(result) => json!({ "result": result }),
        Err(e) => json!({
            "error": { "code": e.code.wire_name(), "message": e.message }
        }),
    }
}

// spec: WEB#github-folders
async fn download(github: &Github, line: &[u8]) -> Result<Value, OiError> {
    let invalid = |message: String| OiError::new(ErrorCode::RequirementsInvalid, message);
    let request: Value = serde_json::from_slice(line)
        .map_err(|e| invalid(format!("the request is not valid JSON: {e}")))?;
    let raw = request
        .get("params")
        .and_then(|p| p.get("url"))
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("`url` is required and must be a string".to_owned()))?;
    let url = GithubUrl::parse(raw).ok_or_else(|| {
        invalid(format!(
            "{raw:?} is not a GitHub URL of the form https://github.com/<owner>/<repo>/tree/<ref>/<folder>"
        ))
    })?;
    let downloaded = github.download(&url, None).await.map_err(|e| match e {
        GithubError::Fetch(message) => {
            tracing::warn!(url = raw, "GitHub folder download failed: {message}");
            OiError::new(ErrorCode::FetchFailed, message)
        }
        GithubError::Source(e) => OiError::new(ErrorCode::BundleInvalid, e.to_string()),
    })?;
    let bundle = Bundle::from_files(downloaded.assembled.files)
        .map_err(|e| OiError::new(ErrorCode::BundleInvalid, e.to_string()))?;
    Ok(json!({
        "bundle": bundle.to_wire(),
        "origin": { "url": url.url, "revision": downloaded.revision },
    }))
}

#[cfg(test)]
mod tests;
