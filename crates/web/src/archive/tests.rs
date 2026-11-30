use std::io::Write;

use super::*;

fn line(archive: &[u8]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "method": "/archive/unpack",
        "params": { "archive": BASE64.encode(archive) },
    }))
    .unwrap()
}

fn tar_gz(build: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    build(&mut builder);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&builder.into_inner().unwrap()).unwrap();
    gz.finish().unwrap()
}

// spec: WEB#definition-archives
#[test]
fn a_packed_definition_comes_back_as_its_bundle() {
    let long = format!("assets/{}/page.html", "deep".repeat(30));
    let bundle = Bundle::from_files([
        ("app.seed.rhai".to_owned(), b"app;".to_vec()),
        (long.clone(), b"<p>".to_vec()),
        ("blob.bin".to_owned(), vec![0xff, 0xfe]),
    ])
    .unwrap();
    let response = unpack(&line(&bundle.to_tar_gz()));
    assert_eq!(
        response["result"]["bundle"],
        Value::Object(bundle.to_wire()),
        "{response}"
    );
    assert!(response["result"]["bundle"][&long].is_string());
}

// spec: WEB#definition-archives
#[test]
fn a_missing_or_undecodable_archive_is_refused_as_invalid_requirements() {
    for request in [
        json!({ "method": "/archive/unpack", "params": {} }),
        json!({ "method": "/archive/unpack", "params": { "archive": "not base64!" } }),
    ] {
        let response = unpack(&serde_json::to_vec(&request).unwrap());
        assert_eq!(
            response["error"]["code"], "requirements_invalid",
            "{response}"
        );
    }
}

// spec: WEB#definition-archives
#[test]
fn what_the_server_would_refuse_is_an_invalid_bundle() {
    let link = tar_gz(|b| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        b.append_link(&mut header, "app.seed.rhai", "/etc/passwd")
            .unwrap();
    });
    let climbing = tar_gz(|b| {
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        // Written through the raw name field, as `append_data` refuses `..`.
        header.as_gnu_mut().unwrap().name[..11].copy_from_slice(b"../escape.x");
        header.set_cksum();
        b.append(&header, &b"x"[..]).unwrap();
    });
    for (what, archive) in [
        ("not gzip", b"app.volume();".to_vec()),
        ("a link", link),
        ("a path out of the bundle", climbing),
    ] {
        let response = unpack(&line(&archive));
        assert_eq!(
            response["error"]["code"], "bundle_invalid",
            "{what}: {response}"
        );
    }
}
