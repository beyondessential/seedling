//! Stand-ins for Canopy, for tests that need the link to reach something.

use std::{
    collections::VecDeque,
    io::Read as _,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use bestool_canopy::{CanopyRequest, CanopyResponse, Error, bytes::Bytes};
use parking_lot::Mutex;
use secrecy::SecretString;

use super::{CanopyError, Connector, Upstream};
use crate::runtime::canopy::{enrolment::Enroller, registration::Registration};

/// A registration with a real P-384 device key, as enrolment mints.
pub fn registration(server_id: &str) -> Registration {
    registration_with(server_id, &rcgen::PKCS_ECDSA_P384_SHA384)
}

/// A registration whose device key is of the kind `alg` names.
pub fn registration_with(server_id: &str, alg: &'static rcgen::SignatureAlgorithm) -> Registration {
    let key = rcgen::KeyPair::generate_for(alg).unwrap();
    Registration {
        server_id: server_id.to_owned(),
        device_id: format!("device-of-{server_id}"),
        api_url: "https://canopy.invalid/".to_owned(),
        device_key: SecretString::new(key.serialize_pem().into()),
    }
}

/// What the fake Canopy answers a request with, by its path and body: a
/// status and a body, or a failure to answer at all.
pub type Answer = Arc<dyn Fn(&str, &[u8]) -> Result<(u16, Vec<u8>), String> + Send + Sync>;

/// A request the fake Canopy was sent, its body as it was before any
/// compression.
#[derive(Debug, Clone)]
pub struct Seen {
    pub path: String,
    pub body: Bytes,
}

/// A connector whose transport answers as `answer` says, recording each
/// request, and holding each request until released when `held`.
pub struct FakeCanopy {
    answer: Answer,
    held: bool,
    release: Arc<tokio::sync::Semaphore>,
    requests: Arc<Mutex<Vec<Seen>>>,
    pub connects: AtomicUsize,
    pub renewals: Arc<AtomicUsize>,
}

impl FakeCanopy {
    pub fn answering(
        answer: impl Fn(&str) -> Result<(u16, Vec<u8>), String> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::answering_requests(move |path, _| answer(path))
    }

    /// One answering by each request's body as well as its path.
    pub fn answering_requests(
        answer: impl Fn(&str, &[u8]) -> Result<(u16, Vec<u8>), String> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            answer: Arc::new(answer),
            held: false,
            release: Arc::new(tokio::sync::Semaphore::new(0)),
            requests: Arc::default(),
            connects: AtomicUsize::new(0),
            renewals: Arc::default(),
        })
    }

    /// One whose every request waits until [`Self::release`] lets it through.
    pub fn holding(
        answer: impl Fn(&str) -> Result<(u16, Vec<u8>), String> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            answer: Arc::new(move |path: &str, _: &[u8]| answer(path)),
            held: true,
            release: Arc::new(tokio::sync::Semaphore::new(0)),
            requests: Arc::default(),
            connects: AtomicUsize::new(0),
            renewals: Arc::default(),
        })
    }

    pub fn release(&self) {
        self.release.add_permits(1);
    }

    /// The path of each request sent, in order.
    pub fn seen(&self) -> Vec<String> {
        self.requests
            .lock()
            .iter()
            .map(|r| r.path.clone())
            .collect()
    }

    /// Each request sent, in order.
    pub fn requests(&self) -> Vec<Seen> {
        self.requests.lock().clone()
    }
}

struct FakeUpstream {
    answer: Answer,
    held: bool,
    release: Arc<tokio::sync::Semaphore>,
    requests: Arc<Mutex<Vec<Seen>>>,
    renewals: Arc<AtomicUsize>,
}

#[derive(Debug)]
struct NoAnswer(String);

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoAnswer {}

#[bestool_canopy::async_trait]
impl Upstream for FakeUpstream {
    async fn call(&self, request: CanopyRequest) -> Result<CanopyResponse, Error> {
        let (parts, body) = request.into_parts();
        let path = parts.uri.path().to_owned();
        let body = if parts.headers.get(http::header::CONTENT_ENCODING)
            == Some(&http::HeaderValue::from_static("gzip"))
        {
            let mut plain = Vec::new();
            flate2::read::GzDecoder::new(&body[..])
                .read_to_end(&mut plain)
                .expect("a gzipped body");
            Bytes::from(plain)
        } else {
            body
        };
        self.requests.lock().push(Seen {
            path: path.clone(),
            body: body.clone(),
        });
        if self.held {
            self.release.acquire().await.unwrap().forget();
        }
        let (status, body) =
            (self.answer)(&path, &body).map_err(|e| Error::transport(NoAnswer(e)))?;
        Ok(http::Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Bytes::from(body))
            .unwrap())
    }

    async fn renew(&self) -> Result<(), String> {
        self.renewals.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[bestool_canopy::async_trait]
impl Connector for FakeCanopy {
    async fn connect(&self, _registration: &Registration) -> Result<Arc<dyn Upstream>, String> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeUpstream {
            answer: Arc::clone(&self.answer),
            held: self.held,
            release: Arc::clone(&self.release),
            requests: Arc::clone(&self.requests),
            renewals: Arc::clone(&self.renewals),
        }))
    }
}

/// The body of a status report's answer that holds nothing.
pub const EMPTY_STATUS: &str = r#"{"backup_now":[],"backup_sources_now":[],"check_severities":{},"names":{"certificates":[],"domains":[],"may_manage_dns":false,"may_manage_tls":false,"paused":false,"registered_names":[]},"tags":{},"wal_archive":[]}"#;

/// An enrolment exchange that answers each enrolment with the next of the
/// outcomes it was given, or never answers once they run out.
#[derive(Default)]
pub struct FakeEnroller {
    outcomes: Mutex<VecDeque<Result<Registration, CanopyError>>>,
    pub tickets: Mutex<Vec<String>>,
}

impl FakeEnroller {
    pub fn answering(
        outcomes: impl IntoIterator<Item = Result<Registration, CanopyError>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            outcomes: Mutex::new(outcomes.into_iter().collect()),
            tickets: Mutex::default(),
        })
    }
}

#[bestool_canopy::async_trait]
impl Enroller for FakeEnroller {
    async fn enrol(
        &self,
        ticket: &str,
        _passphrase: SecretString,
    ) -> Result<Registration, CanopyError> {
        self.tickets.lock().push(ticket.to_owned());
        let next = self.outcomes.lock().pop_front();
        match next {
            Some(outcome) => outcome,
            None => std::future::pending().await,
        }
    }
}
