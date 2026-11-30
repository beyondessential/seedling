//! Downloading a folder of a GitHub repository, for the console to send as a
//! definition.

use std::sync::Arc;

use seedling_bundle::{
    Bundle,
    source::github::{Github, GithubError, GithubUrl},
};
use seedling_protocol::error::{ErrorCode, OiError};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::own_method::{reply, string_param};

/// How many GitHub folders are downloaded at once. Each holds its repository
/// archive in memory, up to the archive limit, so further requests wait.
const CONCURRENT_DOWNLOADS: usize = 2;

/// The GitHub client and the permits that bound how many downloads run at
/// once.
#[derive(Debug, Clone)]
pub struct Downloads {
    github: Github,
    permits: Arc<Semaphore>,
}

impl Downloads {
    pub fn new(github: Github) -> Self {
        Self::with_permits(github, CONCURRENT_DOWNLOADS)
    }

    fn with_permits(github: Github, permits: usize) -> Self {
        Self {
            github,
            permits: Arc::new(Semaphore::new(permits)),
        }
    }
}

/// The response to a `/github/folder` request line, as one JSON object.
// spec: WEB#github-folders
pub async fn folder(downloads: &Downloads, line: &[u8]) -> Value {
    reply(download(downloads, line).await)
}

// spec: WEB#github-folders
async fn download(downloads: &Downloads, line: &[u8]) -> Result<Value, OiError> {
    let raw = string_param(line, "url")?;
    let raw = raw.as_str();
    let url = GithubUrl::parse(raw).ok_or_else(|| {
        OiError::new(ErrorCode::RequirementsInvalid, format!(
            "{raw:?} is not a GitHub URL of the form https://github.com/<owner>/<repo>/tree/<ref>/<folder>"
        ))
    })?;
    let _permit = downloads
        .permits
        .acquire()
        .await
        .map_err(|e| OiError::internal(format!("the download queue is closed: {e}")))?;
    let downloaded = downloads
        .github
        .download(&url, None)
        .await
        .map_err(|e| match e {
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
