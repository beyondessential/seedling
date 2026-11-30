use std::{
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{Router, extract::State, http::StatusCode, response::IntoResponse, routing::get};

use super::*;

/// A stand-in for GitHub's API, serving `tarball` for the ref `main` at
/// commit `abc`, and counting the requests it is sent.
async fn serve(tarball: Vec<u8>) -> (Arc<AtomicUsize>, Downloads) {
    let hits = Arc::new(AtomicUsize::new(0));
    let commits = |State((hits, _)): State<(Arc<AtomicUsize>, Arc<Vec<u8>>)>,
                   axum::extract::Path((_, _, git_ref)): axum::extract::Path<(
        String,
        String,
        String,
    )>| async move {
        hits.fetch_add(1, Ordering::SeqCst);
        if git_ref == "main" {
            "abc".into_response()
        } else {
            StatusCode::NOT_FOUND.into_response()
        }
    };
    let archive = |State((hits, tarball)): State<(Arc<AtomicUsize>, Arc<Vec<u8>>)>| async move {
        hits.fetch_add(1, Ordering::SeqCst);
        tarball.as_ref().clone()
    };
    let app = Router::new()
        .route("/repos/{owner}/{repo}/commits/{*git_ref}", get(commits))
        .route("/repos/{owner}/{repo}/tarball/{sha}", get(archive))
        .with_state((Arc::clone(&hits), Arc::new(tarball)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let github = Github::new("seedling-web-test", None)
        .unwrap()
        .with_api(format!("http://{addr}"));
    (hits, Downloads::new(github))
}

fn tarball(build: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    build(&mut builder);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&builder.into_inner().unwrap()).unwrap();
    gz.finish().unwrap()
}

fn file(b: &mut tar::Builder<Vec<u8>>, path: &str, contents: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_size(contents.len() as u64);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Regular);
    b.append_data(&mut header, path, contents).unwrap();
}

fn line(url: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({ "method": "/github/folder", "params": { "url": url } })).unwrap()
}

// spec: WEB#github-folders
#[tokio::test]
async fn a_folder_comes_back_as_a_bundle_with_its_origin() {
    let (_, github) = serve(tarball(|b| {
        file(b, "o-r-abc/apps/web/app.seed.rhai", b"app;");
        file(b, "o-r-abc/README.md", b"top");
    }))
    .await;
    let url = "https://github.com/o/r/tree/main/apps/web";
    let response = folder(&github, &line(url)).await;
    assert_eq!(
        response["result"],
        json!({
            "bundle": { "app.seed.rhai": "YXBwOw==" },
            "origin": { "url": url, "revision": "abc" },
        })
    );
}

// spec: WEB#github-folders
#[tokio::test]
async fn a_url_not_naming_a_folder_is_refused_before_github_is_asked() {
    let (hits, github) = serve(Vec::new()).await;
    for request in [
        line("https://github.com/o/r"),
        line("https://example.com/o/r/tree/main/x"),
        serde_json::to_vec(&json!({ "method": "/github/folder", "params": {} })).unwrap(),
    ] {
        let response = folder(&github, &request).await;
        assert_eq!(
            response["error"]["code"], "requirements_invalid",
            "{response}"
        );
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

// spec: WEB#github-folders
#[tokio::test]
async fn an_unknown_ref_is_a_fetch_failure() {
    let (_, github) = serve(Vec::new()).await;
    let response = folder(&github, &line("https://github.com/o/r/tree/nope/x")).await;
    assert_eq!(response["error"]["code"], "fetch_failed", "{response}");
}

// spec: WEB#github-folders
#[tokio::test]
async fn an_empty_folder_or_a_link_in_it_is_an_invalid_bundle() {
    let (_, github) = serve(tarball(|b| file(b, "o-r-abc/README.md", b"top"))).await;
    let response = folder(&github, &line("https://github.com/o/r/tree/main/x")).await;
    assert_eq!(response["error"]["code"], "bundle_invalid", "{response}");

    let (_, github) = serve(tarball(|b| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        b.append_link(&mut header, "o-r-abc/x/app.seed.rhai", "/etc/passwd")
            .unwrap();
    }))
    .await;
    let response = folder(&github, &line("https://github.com/o/r/tree/main/x")).await;
    assert_eq!(response["error"]["code"], "bundle_invalid", "{response}");
}

#[tokio::test]
async fn a_download_waits_while_every_permit_is_held() {
    let (hits, downloads) = serve(tarball(|b| file(b, "o-r-abc/x/app.seed.rhai", b"app;"))).await;
    let downloads = Downloads::with_permits(downloads.github, 1);
    let held = downloads.permits.acquire().await.unwrap();
    let request = line("https://github.com/o/r/tree/main/x");
    let waiting = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        folder(&downloads, &request),
    )
    .await;
    assert!(waiting.is_err(), "the download ran without a permit");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    drop(held);
    let response = folder(&downloads, &request).await;
    assert!(response["result"]["bundle"].is_object(), "{response}");
}
