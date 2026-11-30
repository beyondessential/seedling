use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};

use super::*;

/// A stand-in for GitHub's API: refs resolve to commits, and each commit
/// serves `tarball`, or the status `tarball_status` where one is set.
#[derive(Default)]
struct Mock {
    refs: BTreeMap<String, String>,
    tarball: Vec<u8>,
    tarball_status: Option<StatusCode>,
    commits_status: Option<StatusCode>,
    /// Serve the tarball in pieces without a length, as a stream.
    chunked: bool,
    /// Each ref asked about, in order, and the authorisation it came with.
    asked: Vec<(String, Option<String>)>,
}

type Shared = Arc<Mutex<Mock>>;

async fn commits(
    State(mock): State<Shared>,
    Path((_, _, git_ref)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let mut mock = mock.lock().unwrap();
    let auth = headers
        .get("authorization")
        .map(|v| v.to_str().unwrap().to_owned());
    mock.asked.push((git_ref.clone(), auth));
    if let Some(status) = mock.commits_status {
        return status.into_response();
    }
    match mock.refs.get(&git_ref) {
        Some(sha) => format!("{sha}\n").into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn tarball(State(mock): State<Shared>) -> Response {
    let mock = mock.lock().unwrap();
    if let Some(status) = mock.tarball_status {
        return status.into_response();
    }
    if mock.chunked {
        let pieces: Vec<Result<Vec<u8>, std::io::Error>> =
            mock.tarball.chunks(16).map(|c| Ok(c.to_vec())).collect();
        return Body::from_stream(futures_util::stream::iter(pieces)).into_response();
    }
    mock.tarball.clone().into_response()
}

async fn serve(mock: Mock) -> (Shared, String) {
    let shared = Arc::new(Mutex::new(mock));
    let app = Router::new()
        .route("/repos/{owner}/{repo}/commits/{*git_ref}", get(commits))
        .route("/repos/{owner}/{repo}/tarball/{sha}", get(tarball))
        .with_state(Arc::clone(&shared));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (shared, format!("http://{addr}"))
}

fn github(api: &str) -> Github {
    Github::new("seedling-test", None).unwrap().with_api(api)
}

fn tarball_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        builder.append_data(&mut header, path, *contents).unwrap();
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&builder.into_inner().unwrap()).unwrap();
    gz.finish().unwrap()
}

fn url(raw: &str) -> GithubUrl {
    GithubUrl::parse(raw).unwrap()
}

// spec: CLI#definition-sources
#[test]
fn github_folder_urls_split_into_every_ref_and_path() {
    let url = url("https://github.com/org/repo/tree/release/2.12/demos/hello-world");
    assert_eq!((url.owner.as_str(), url.repo.as_str()), ("org", "repo"));
    let splits: Vec<_> = url.splits().collect();
    assert_eq!(
        splits[0],
        ("release".to_owned(), "2.12/demos/hello-world".to_owned())
    );
    assert_eq!(
        splits[1],
        ("release/2.12".to_owned(), "demos/hello-world".to_owned())
    );
    assert!(GithubUrl::parse("https://github.com/org/repo").is_none());
    assert!(GithubUrl::parse("./local/folder").is_none());
}

#[test]
fn the_token_is_never_printed() {
    let client = Github::new("seedling-test", Some("ghp_sekrit".to_owned())).unwrap();
    let shown = format!("{client:?}");
    assert!(!shown.contains("ghp_sekrit"), "{shown}");
    assert!(shown.contains("<redacted>"), "{shown}");
}

// spec: WEB#github-folders
#[test]
fn a_url_with_an_empty_or_dot_segment_is_not_a_folder_url() {
    for raw in [
        "https://github.com/o/r/tree/main/../x",
        "https://github.com/o/r/tree/main/./x",
        "https://github.com/o/r/tree/main//x",
        "http://github.com/o/r/tree/main/x",
        "https://github.com/../x/tree/main/y",
        "https://github.com/o/../tree/main/y",
        "https://github.com/o?x=1/r/tree/main/y",
        "https://github.com/o/r#x/tree/main/y",
    ] {
        assert!(GithubUrl::parse(raw).is_none(), "{raw}");
    }
}

// spec: WEB#github-folders
#[tokio::test]
async fn a_ref_holding_a_query_character_stays_in_the_path() {
    let (mock, api) = serve(Mock::default()).await;
    github(&api)
        .download(&url("https://github.com/o/r/tree/a?b/x"), None)
        .await
        .unwrap_err();
    let asked: Vec<_> = mock
        .lock()
        .unwrap()
        .asked
        .iter()
        .map(|(r, _)| r.clone())
        .collect();
    assert_eq!(asked, ["a?b", "a?b/x"]);
}

// spec: CLI#definition-sources
#[tokio::test]
async fn the_shortest_ref_that_resolves_is_taken() {
    let (mock, api) = serve(Mock {
        refs: BTreeMap::from([("release/2".to_owned(), "abc123".to_owned())]),
        tarball: tarball_of(&[
            ("o-r-abc123/apps/web/app.seed.rhai", b"app;"),
            ("o-r-abc123/README.md", b"top"),
        ]),
        ..Mock::default()
    })
    .await;
    let got = github(&api)
        .download(&url("https://github.com/o/r/tree/release/2/apps/web"), None)
        .await
        .unwrap();
    assert_eq!(got.revision, "abc123");
    assert_eq!(
        got.assembled.files.keys().collect::<Vec<_>>(),
        ["app.seed.rhai"]
    );
    let asked: Vec<_> = mock
        .lock()
        .unwrap()
        .asked
        .iter()
        .map(|(r, _)| r.clone())
        .collect();
    assert_eq!(asked, ["release", "release/2"]);
}

// spec: WEB#configuration
#[tokio::test]
async fn a_token_authenticates_each_request() {
    let (mock, api) = serve(Mock {
        refs: BTreeMap::from([("main".to_owned(), "abc".to_owned())]),
        tarball: tarball_of(&[("o-r-abc/x/app.seed.rhai", b"app;")]),
        ..Mock::default()
    })
    .await;
    Github::new("seedling-test", Some("sekrit".to_owned()))
        .unwrap()
        .with_api(&api)
        .download(&url("https://github.com/o/r/tree/main/x"), None)
        .await
        .unwrap();
    assert_eq!(
        mock.lock().unwrap().asked[0].1.as_deref(),
        Some("Bearer sekrit")
    );
}

// spec: WEB#github-folders
#[tokio::test]
async fn a_ref_that_resolves_nowhere_is_a_fetch_failure() {
    let (_, api) = serve(Mock::default()).await;
    let err = github(&api)
        .download(&url("https://github.com/o/r/tree/nope/x"), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GithubError::Fetch(m) if m.contains("names no branch")),
        "{err:?}"
    );
}

// spec: WEB#github-folders
#[tokio::test]
async fn a_refusal_is_a_fetch_failure() {
    let (_, api) = serve(Mock {
        commits_status: Some(StatusCode::FORBIDDEN),
        ..Mock::default()
    })
    .await;
    let err = github(&api)
        .download(&url("https://github.com/o/r/tree/main/x"), None)
        .await
        .unwrap_err();
    assert!(matches!(err, GithubError::Fetch(_)), "{err:?}");

    let (_, api) = serve(Mock {
        refs: BTreeMap::from([("main".to_owned(), "abc".to_owned())]),
        tarball_status: Some(StatusCode::INTERNAL_SERVER_ERROR),
        ..Mock::default()
    })
    .await;
    let err = github(&api)
        .download(&url("https://github.com/o/r/tree/main/x"), None)
        .await
        .unwrap_err();
    assert!(matches!(err, GithubError::Fetch(_)), "{err:?}");
}

// spec: CLI#definition-sources
#[tokio::test]
async fn an_archive_over_the_limit_is_abandoned_with_or_without_a_length() {
    for chunked in [false, true] {
        let (_, api) = serve(Mock {
            refs: BTreeMap::from([("main".to_owned(), "abc".to_owned())]),
            tarball: vec![0; 1000],
            chunked,
            ..Mock::default()
        })
        .await;
        let mut client = github(&api);
        client.limit = 100;
        let err = client
            .download(&url("https://github.com/o/r/tree/main/x"), None)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, GithubError::Fetch(m) if m.contains("100-byte limit")),
            "chunked {chunked}: {err:?}"
        );
    }
}

// spec: WEB#github-folders
#[tokio::test]
async fn an_empty_folder_is_a_source_error() {
    let (_, api) = serve(Mock {
        refs: BTreeMap::from([("main".to_owned(), "abc".to_owned())]),
        tarball: tarball_of(&[("o-r-abc/README.md", b"top")]),
        ..Mock::default()
    })
    .await;
    let err = github(&api)
        .download(&url("https://github.com/o/r/tree/main/missing"), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GithubError::Source(e) if e.to_string().contains("holds no files")),
        "{err:?}"
    );
}

// spec: WEB#github-folders
#[tokio::test]
async fn a_link_in_the_folder_is_a_source_error() {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    builder
        .append_link(&mut header, "o-r-abc/x/app.seed.rhai", "/etc/passwd")
        .unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&builder.into_inner().unwrap()).unwrap();
    let (_, api) = serve(Mock {
        refs: BTreeMap::from([("main".to_owned(), "abc".to_owned())]),
        tarball: gz.finish().unwrap(),
        ..Mock::default()
    })
    .await;
    let err = github(&api)
        .download(&url("https://github.com/o/r/tree/main/x"), None)
        .await
        .unwrap_err();
    assert!(matches!(err, GithubError::Source(_)), "{err:?}");
}

// spec: CLI#definition-sources
#[tokio::test]
async fn a_response_that_stalls_is_given_up_as_a_fetch_failure() {
    let app = Router::new().route(
        "/repos/{owner}/{repo}/commits/{*git_ref}",
        get(|| async {
            std::future::pending::<()>().await;
            "never"
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client =
        Github::with_read_timeout("seedling-test", None, std::time::Duration::from_millis(200))
            .unwrap()
            .with_api(format!("http://{addr}"));
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        client.download(&url("https://github.com/o/r/tree/main/x"), None),
    )
    .await
    .expect("the stalled request was given up")
    .unwrap_err();
    assert!(matches!(err, GithubError::Fetch(_)), "{err:?}");
}

// spec: CLI#definition-sources
#[tokio::test]
async fn a_ref_is_looked_for_in_a_bounded_number_of_segments() {
    let (mock, api) = serve(Mock::default()).await;
    let deep = format!("https://github.com/o/r/tree/{}", vec!["a"; 100].join("/"));
    let err = github(&api).download(&url(&deep), None).await.unwrap_err();
    assert!(matches!(err, GithubError::Fetch(_)), "{err:?}");
    assert_eq!(mock.lock().unwrap().asked.len(), MAX_REF_SEGMENTS);
}
