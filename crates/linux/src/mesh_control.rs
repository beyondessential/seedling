//! The control interface of the mesh process: requests over a Unix socket that
//! only processes of the same user can use.
//!
//! Each request has a connection to itself. The client writes the request as a
//! line and ends its side, and the server writes the response and closes.

use std::{io, path::Path, sync::Arc, time::Duration};

use seedling_core::runtime::mesh::control::Request;
use seedling_protocol::{
    REQUEST_LIMIT,
    error::{ErrorCode, OiError},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use snafu::{ResultExt, Snafu};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};
use tracing::{debug, warn};

/// How long either end has to get a request across, which goes no further than
/// this machine.
const TO_ASK: Duration = Duration::from_secs(10);

/// How long to leave it when a connection can't be taken.
const PAUSE: Duration = Duration::from_millis(500);

#[derive(Debug, Snafu)]
pub enum AskError {
    #[snafu(display("the mesh process does not answer: {source}"))]
    Unreachable { source: io::Error },
    #[snafu(display("the mesh process gave an answer that cannot be read: {reason}"))]
    Unreadable { reason: String },
    #[snafu(display("{}", error.message))]
    Refused { error: OiError },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Response {
    Result(Value),
    Error(OiError),
}

/// Make a request of whatever listens on a socket, and wait for its answer
/// however long that takes.
// spec: MPRC#direction
pub async fn ask(socket: &Path, request: &Request) -> Result<Value, AskError> {
    let sent = async {
        let mut stream = UnixStream::connect(socket).await?;
        let mut line = serde_json::to_vec(request).map_err(io::Error::other)?;
        line.push(b'\n');
        stream.write_all(&line).await?;
        stream.shutdown().await?;
        io::Result::Ok(stream)
    };
    let mut stream = tokio::time::timeout(TO_ASK, sent)
        .await
        .map_err(io::Error::from)
        .flatten()
        .context(UnreachableSnafu)?;
    let answer = read_all(&mut stream).await.context(UnreachableSnafu)?;
    if answer.is_empty() {
        let source = io::Error::from(io::ErrorKind::UnexpectedEof);
        return Err(AskError::Unreachable { source });
    }
    match serde_json::from_slice(&answer) {
        Ok(Response::Result(result)) => Ok(result),
        Ok(Response::Error(error)) => RefusedSnafu { error }.fail(),
        Err(error) => UnreadableSnafu {
            reason: error.to_string(),
        }
        .fail(),
    }
}

async fn read_all(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut read = Vec::new();
    from.take(REQUEST_LIMIT as u64 + 1)
        .read_to_end(&mut read)
        .await?;
    match read.len() > REQUEST_LIMIT {
        true => Err(io::Error::other("it is longer than is accepted")),
        false => Ok(read),
    }
}

/// Listen on a socket, in place of one that nothing listens on any longer.
pub async fn listen(socket: &Path) -> io::Result<UnixListener> {
    match UnixStream::connect(socket).await {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another process listens there",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            std::fs::remove_file(socket)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    UnixListener::bind(socket)
}

/// Answer every request that a process of this one's user makes.
// spec: MPRC#direction
pub async fn serve<F, A>(listener: UnixListener, answer: F)
where
    F: Fn(Request) -> A + Send + Sync + 'static,
    A: Future<Output = Result<Value, OiError>> + Send,
{
    let answer = Arc::new(answer);
    let own = rustix::process::geteuid().as_raw();
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                warn!("could not take a connection to the control interface: {error}");
                tokio::time::sleep(PAUSE).await;
                continue;
            }
        };
        match stream.peer_cred() {
            Ok(peer) if peer.uid() == own => {}
            Ok(peer) => {
                warn!(
                    uid = peer.uid(),
                    "refused another user the control interface"
                );
                continue;
            }
            Err(error) => {
                warn!("refused someone unknown the control interface: {error}");
                continue;
            }
        }
        let answer = answer.clone();
        tokio::spawn(async move {
            if let Err(error) = converse(stream, &*answer).await {
                debug!("a request on the control interface was cut off: {error}");
            }
        });
    }
}

async fn converse<F, A>(mut stream: UnixStream, answer: &F) -> io::Result<()>
where
    F: Fn(Request) -> A,
    A: Future<Output = Result<Value, OiError>>,
{
    let asked = tokio::time::timeout(TO_ASK, read_all(&mut stream)).await??;
    let response = match serde_json::from_slice(&asked) {
        Ok(request) => match answer(request).await {
            Ok(result) => Response::Result(result),
            Err(error) => Response::Error(error),
        },
        Err(error) => Response::Error(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("not a request: {error}"),
        )),
    };
    let response = serde_json::to_vec(&response).map_err(io::Error::other)?;
    stream.write_all(&response).await?;
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn request(method: &str) -> Request {
        Request {
            method: method.into(),
            actor: None,
            params: json!({"a": 1}),
        }
    }

    // spec: MPRC#direction
    #[tokio::test]
    async fn a_request_is_answered_or_refused() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("mesh.sock");
        let gone = ask(&socket, &request("/x")).await.unwrap_err();
        assert!(matches!(gone, AskError::Unreachable { .. }), "{gone}");

        // One that was left behind is taken over.
        drop(UnixListener::bind(&socket).unwrap());
        let listener = listen(&socket).await.unwrap();
        let serving = tokio::spawn(serve(listener, |request| async move {
            match request.method.as_str() {
                "/echo" => Ok(request.params),
                _ => Err(OiError::not_found("no such method")),
            }
        }));
        assert_eq!(
            ask(&socket, &request("/echo")).await.unwrap(),
            json!({"a": 1})
        );
        match ask(&socket, &request("/other")).await.unwrap_err() {
            AskError::Refused { error } => assert_eq!(error.code, ErrorCode::NotFound),
            other => panic!("{other}"),
        }
        let taken = listen(&socket).await.unwrap_err();
        assert_eq!(taken.kind(), io::ErrorKind::AddrInUse);
        serving.abort();
    }

    #[tokio::test]
    async fn what_is_not_a_request_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("mesh.sock");
        let listener = listen(&socket).await.unwrap();
        tokio::spawn(serve(listener, |_| async { Ok(Value::Null) }));
        let mut stream = UnixStream::connect(&socket).await.unwrap();
        stream.write_all(b"[1, 2").await.unwrap();
        stream.shutdown().await.unwrap();
        let answer = read_all(&mut stream).await.unwrap();
        let answer: Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer["error"]["code"], "requirements_invalid");
    }
}
