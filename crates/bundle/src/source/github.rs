//! Reading a definition from a folder of a GitHub repository, at a branch,
//! tag or commit.

use std::time::Duration;

use semver::Version;

use super::{Assembled, SourceError, read_archive_definition};

/// The API every request goes to, unless a client is pointed elsewhere.
pub const API_BASE: &str = "https://api.github.com";

/// The most `/`-separated segments a ref is looked for in. No real branch or
/// tag name comes near it.
pub const MAX_REF_SEGMENTS: usize = 8;

/// How long a connection to GitHub may take to open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a response from GitHub may send nothing before the request is
/// given up.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// The most of a repository archive a download receives, counted as
/// downloaded, before decompression.
// spec: CLI#definition-sources
pub const ARCHIVE_LIMIT: u64 = 50_000_000;

/// A GitHub URL naming a folder: `https://github.com/<owner>/<repo>/tree/<rest>`,
/// where `<rest>` is a ref followed by a path and the split between them is
/// only known once the ref is resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct GithubUrl {
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub rest: Vec<String>,
}

impl GithubUrl {
    /// Parse `raw`, or `None` when it is not a GitHub URL naming a folder.
    ///
    /// A segment that is empty, `.` or `..` is refused here: no ref holds
    /// one, and in the folder it would name a path the URL does not spell.
    /// The owner and repository take only the characters GitHub allows in
    /// them, so neither can rewrite the API path they are placed in.
    pub fn parse(raw: &str) -> Option<Self> {
        let path = raw.strip_prefix("https://github.com/")?;
        let mut parts = path.trim_end_matches('/').split('/');
        let owner = parts.next()?.to_owned();
        let repo = parts.next()?.to_owned();
        if parts.next()? != "tree" {
            return None;
        }
        let rest: Vec<String> = parts.map(str::to_owned).collect();
        if rest.is_empty() || !is_name(&owner) || !is_name(&repo) {
            return None;
        }
        if rest.iter().any(|s| matches!(s.as_str(), "" | "." | "..")) {
            return None;
        }
        Some(Self {
            url: raw.to_owned(),
            owner,
            repo,
            rest,
        })
    }

    /// Each way of splitting the rest into a ref and a folder, shortest ref
    /// first, for refs of up to [`MAX_REF_SEGMENTS`] segments.
    // spec: CLI#definition-sources
    pub fn splits(&self) -> impl Iterator<Item = (String, String)> + '_ {
        // Each candidate costs a request to GitHub, so a URL with many
        // segments cannot drive one request per segment.
        (1..=self.rest.len().min(MAX_REF_SEGMENTS))
            .map(|n| (self.rest[..n].join("/"), self.rest[n..].join("/")))
    }
}

/// Whether `s` is a GitHub owner or repository name: letters, digits, `-`,
/// `_` and `.`, and not `.` or `..`.
fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Why a GitHub folder could not be read.
#[derive(Debug)]
pub enum GithubError {
    /// GitHub could not be reached or refused a request, the URL names no
    /// branch, tag or commit, or the archive is over [`ARCHIVE_LIMIT`].
    Fetch(String),
    /// The downloaded folder could not be read and assembled.
    Source(SourceError),
}

impl From<SourceError> for GithubError {
    fn from(e: SourceError) -> Self {
        Self::Source(e)
    }
}

impl std::fmt::Display for GithubError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fetch(e) => f.write_str(e),
            Self::Source(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for GithubError {}

/// A downloaded folder and the commit its ref resolved to.
#[derive(Debug)]
pub struct Downloaded {
    pub assembled: Assembled,
    /// The commit's id.
    pub revision: String,
}

/// A repository archive downloaded at a resolved commit, with the folder
/// the URL named in it.
#[derive(Debug)]
pub struct Fetched {
    url: String,
    folder: String,
    revision: String,
    archive: Vec<u8>,
}

impl Fetched {
    /// Read the folder out of the archive. This decompresses the archive,
    /// which can take a while, so a server runs it off its async runtime.
    ///
    /// Where `running` is given, the definition is held to it before its
    /// include table is read.
    // spec: CLI#definition-sources
    pub fn read(self, running: Option<&Version>) -> Result<Downloaded, GithubError> {
        let assembled = read_archive_definition(&self.archive, &self.folder, running)?;
        if assembled.files.is_empty() {
            return Err(SourceError::Other(format!("{} holds no files", self.url)).into());
        }
        Ok(Downloaded {
            assembled,
            revision: self.revision,
        })
    }
}

/// A client for GitHub's API, with the token it authenticates with.
#[derive(Clone)]
pub struct Github {
    client: reqwest::Client,
    api: String,
    token: Option<String>,
    /// The archive limit, [`ARCHIVE_LIMIT`] outside tests.
    limit: u64,
}

// The token reaches private repositories, so it is never printed.
impl std::fmt::Debug for Github {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Github")
            .field("api", &self.api)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl Github {
    /// A client identifying itself as `user_agent`, authenticating with
    /// `token` where one is given.
    pub fn new(user_agent: &str, token: Option<String>) -> Result<Self, String> {
        Self::with_read_timeout(user_agent, token, READ_TIMEOUT)
    }

    /// As [`Self::new`], giving up on a response that sends nothing for
    /// `read_timeout`.
    fn with_read_timeout(
        user_agent: &str,
        token: Option<String>,
        read_timeout: Duration,
    ) -> Result<Self, String> {
        // A stalled connection gives up rather than hanging the download,
        // and with it whatever waits on it. The read timeout applies to each
        // read, so a large archive arriving steadily is never cut off.
        let client = reqwest::Client::builder()
            .user_agent(user_agent)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(read_timeout)
            .build()
            .map_err(|e| format!("cannot build an HTTP client: {e}"))?;
        Ok(Self {
            client,
            api: API_BASE.to_owned(),
            token,
            limit: ARCHIVE_LIMIT,
        })
    }

    /// This client with its requests sent to `api` in place of GitHub's.
    pub fn with_api(mut self, api: impl Into<String>) -> Self {
        self.api = api.into();
        self
    }

    /// The API URL with `segments` appended to its path, each
    /// percent-encoded as a single segment.
    fn endpoint(&self, segments: &[&str]) -> Result<reqwest::Url, GithubError> {
        let mut url = reqwest::Url::parse(&self.api)
            .map_err(|e| GithubError::Fetch(format!("the GitHub API address is invalid: {e}")))?;
        url.path_segments_mut()
            .map_err(|()| GithubError::Fetch("the GitHub API address takes no path".to_owned()))?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    fn get(&self, url: &reqwest::Url) -> reqwest::RequestBuilder {
        let req = self.client.get(url.clone());
        match &self.token {
            Some(token) => req.bearer_auth(token),
            None => req,
        }
    }

    /// Resolve the URL's ref to a commit, download that commit, and read the
    /// folder out of it.
    ///
    /// Where `running` is given, the definition is held to it before its
    /// include table is read.
    // spec: CLI#definition-sources
    pub async fn download(
        &self,
        url: &GithubUrl,
        running: Option<&Version>,
    ) -> Result<Downloaded, GithubError> {
        self.fetch(url).await?.read(running)
    }

    /// Resolve the URL's ref to a commit and download that commit's
    /// archive, leaving the folder to be read out of it by
    /// [`Fetched::read`], which decompresses and so blocks.
    // spec: CLI#definition-sources
    pub async fn fetch(&self, url: &GithubUrl) -> Result<Fetched, GithubError> {
        let mut resolved = None;
        for (git_ref, folder) in url.splits() {
            // Each segment of the ref is percent-encoded, so a `?` or `#` in
            // it stays part of the path.
            let mut path = vec!["repos", &url.owner, &url.repo, "commits"];
            path.extend(git_ref.split('/'));
            let api = self.endpoint(&path)?;
            let resp = self
                .get(&api)
                .header("Accept", "application/vnd.github.sha")
                .send()
                .await
                .map_err(|e| GithubError::Fetch(format!("cannot reach GitHub: {e}")))?;
            if resp.status().is_success() {
                let sha = resp.text().await.map_err(|e| {
                    GithubError::Fetch(format!("cannot read GitHub's response: {e}"))
                })?;
                resolved = Some((sha.trim().to_owned(), folder));
                break;
            }
            if resp.status() != reqwest::StatusCode::NOT_FOUND
                && resp.status() != reqwest::StatusCode::UNPROCESSABLE_ENTITY
            {
                return Err(GithubError::Fetch(format!(
                    "GitHub refused {api}: {}",
                    resp.status()
                )));
            }
        }
        let (sha, folder) = resolved.ok_or_else(|| {
            GithubError::Fetch(format!(
                "{} names no branch, tag, or commit in its first {MAX_REF_SEGMENTS} segments",
                url.url
            ))
        })?;

        let tarball = self.endpoint(&["repos", &url.owner, &url.repo, "tarball", &sha])?;
        let archive = self.download_archive(&tarball).await?;
        Ok(Fetched {
            url: url.url.clone(),
            folder,
            revision: sha,
            archive,
        })
    }

    /// Download `tarball`, stopping once more than the archive limit has
    /// arrived.
    // spec: CLI#definition-sources
    async fn download_archive(&self, tarball: &reqwest::Url) -> Result<Vec<u8>, GithubError> {
        let limit = self.limit;
        let over = || {
            GithubError::Fetch(format!(
                "{tarball} is larger than the {limit}-byte limit on a repository archive"
            ))
        };
        let mut resp = self
            .get(tarball)
            .send()
            .await
            .map_err(|e| GithubError::Fetch(format!("cannot download {tarball}: {e}")))?;
        if !resp.status().is_success() {
            return Err(GithubError::Fetch(format!(
                "GitHub refused {tarball}: {}",
                resp.status()
            )));
        }
        if resp.content_length().is_some_and(|n| n > limit) {
            return Err(over());
        }
        // Reserved up front where GitHub gives the length, which the check
        // above has already held to the limit.
        let mut bytes = Vec::with_capacity(resp.content_length().unwrap_or(0) as usize);
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| GithubError::Fetch(format!("cannot download {tarball}: {e}")))?
        {
            if (bytes.len() + chunk.len()) as u64 > limit {
                return Err(over());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests;
