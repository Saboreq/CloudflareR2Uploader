use std::{collections::BTreeMap, time::Duration};

use fake_r2::{
    faults::{Fault, Rule, slow_down},
    store::Object,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::{client, operations::Entry, preview::Preview};

#[tokio::test]
async fn a_folder_is_listed_in_pages() {
    let f = Fixture::new().await;
    for index in 0..600 {
        f.server.put(&format!("many/{index:03}"), "x");
    }
    f.server.put("many/", "");
    f.server.put("many/sub/deep.txt", "x");
    let connection = f.connect();
    let mut token = None;
    let mut sizes = Vec::new();
    let mut names = Vec::new();
    loop {
        let page = connection
            .list("many/", token.as_deref(), &never())
            .await
            .unwrap();
        sizes.push(page.items.len());
        names.extend(
            page.items
                .into_iter()
                .map(|item| (item.name, item.is_folder)),
        );
        token = page.next;
        if token.is_none() {
            break;
        }
    }
    // The first page is one shorter, because the folder's own marker is not shown.
    assert_eq!(sizes, [249, 250, 102]);
    assert_eq!(names[0], ("000".to_owned(), false));
    assert!(names.contains(&("sub".to_owned(), true)));

    let all = connection.list_many("many/", None, &never()).await.unwrap();
    assert_eq!((all.items.len(), all.next), (601, None));
}

#[tokio::test]
async fn unusual_names_are_kept_exactly() {
    let f = Fixture::new().await;
    for key in [" lead.txt", "a//b.txt", "dir /x", "zażółć/报告 +&=?#%.txt"] {
        f.server.put(key, key.to_owned());
    }
    let connection = f.connect();
    let list = |prefix: &'static str| {
        let connection = connection.clone();
        async move {
            let page = connection.list(prefix, None, &never()).await.unwrap();
            page.items
                .into_iter()
                .map(|item| (item.key, item.name))
                .collect::<Vec<_>>()
        }
    };
    let pair = |key: &str, name: &str| (key.to_owned(), name.to_owned());
    assert!(list("").await.contains(&pair(" lead.txt", " lead.txt")));
    assert_eq!(list("a/").await, [pair("a//", "/")]);
    assert_eq!(list("a//").await, [pair("a//b.txt", "b.txt")]);
    let odd = "zażółć/报告 +&=?#%.txt";
    assert_eq!(list("zażółć/").await, [pair(odd, "报告 +&=?#%.txt")]);

    let details = connection.details(odd, &never()).await.unwrap();
    assert_eq!(details.size, odd.len() as u64);
    // Deleting "a//" must not take anything else below "a/".
    f.server.put("a/keep.txt", "x");
    let plan = f.plan(&[folder("a//"), f.listed(odd)]).await;
    assert_eq!(plan.entries.len(), 2);
    connection.delete(&plan, &quiet, &never()).await.unwrap();
    assert_eq!(f.server.keys(), [" lead.txt", "a/keep.txt", "dir /x"]);
}

#[tokio::test]
async fn details_show_everything_r2_stores() {
    let f = Fixture::new().await;
    let headers = [
        ("content-type", "image/png"),
        ("cache-control", "max-age=60"),
        ("content-disposition", "inline"),
        ("x-amz-meta-author", "someone"),
    ];
    let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
    f.server
        .put_object("a.png", Object::new("data".into(), BTreeMap::from(headers)));
    let details = f.connect().details("a.png", &never()).await.unwrap();
    assert_eq!((details.size, details.etag.len()), (4, 32));
    assert_eq!(details.content_type, "image/png");
    assert_eq!(details.cache_control, "max-age=60");
    assert_eq!(details.content_disposition, "inline");
    assert_eq!(details.custom["author"], "someone");
    assert!(details.modified.is_some());
}

#[tokio::test]
async fn the_plan_has_the_true_numbers() {
    let f = Fixture::new().await;
    for index in 0..2500 {
        f.server.put(&format!("docs/sub/{index}"), "12345");
    }
    f.server.put("docs/", "");
    f.server.put("docs2/other", "x");
    f.server.put("single.txt", "abc");
    let plan = f
        .plan(&[folder("docs/"), f.listed("single.txt"), folder("docs/")])
        .await;
    assert_eq!(plan.entries.len(), 2502);
    assert_eq!(plan.total_bytes, 12_503);
    assert!(plan.entries.is_sorted_by_key(|entry| &entry.key));
    let entry = plan
        .entries
        .iter()
        .find(|entry| entry.key == "docs/sub/7")
        .unwrap();
    assert_eq!(entry.relative, "docs/sub/7");

    // An object that appears after the question is not deleted.
    f.server.put("docs/new.txt", "new");
    let deleted = f.connect().delete(&plan, &quiet, &never()).await.unwrap();
    assert_eq!((deleted.count, deleted.failures.len()), (2502, 0));
    assert_eq!(f.server.keys(), ["docs/new.txt", "docs2/other"]);
    assert_eq!(f.server.count("DeleteObjects"), 3);
}

#[tokio::test]
async fn objects_that_cannot_be_deleted_are_reported() {
    let f = Fixture::new().await;
    for key in ["a", "locked", "z"] {
        f.server.put(key, "x");
    }
    let items = ["a", "locked", "z"].map(|key| f.listed(key));
    let plan = f.plan(&items).await;
    let deleted = f.connect().delete(&plan, &quiet, &never()).await.unwrap();
    assert_eq!(deleted.count, 2);
    assert_eq!(deleted.failures[0].key, "locked");
    assert_eq!(f.server.keys(), ["locked"]);

    f.server
        .set_rules([Rule::new("DeleteObjects", slow_down())]);
    let plan = f.plan(&[f.listed("locked")]).await;
    let deleted = f.connect().delete(&plan, &quiet, &never()).await.unwrap();
    assert_eq!((deleted.count, deleted.failures.len()), (0, 1));
}

#[tokio::test]
async fn copies_and_moves_keep_the_contents() {
    let f = Fixture::new().await;
    f.server.put("a b/x+y.txt", "one");
    f.server.put("a b/sub/z.txt", "two");
    let connection = f.connect();
    let source = f.listed("a b/x+y.txt");
    let copy = |item: Item, to: &'static str, delete| {
        let connection = connection.clone();
        async move { connection.copy(&item, to, delete, &quiet, &never()).await }
    };
    copy(source.clone(), "copy.txt", false).await.unwrap();
    assert_eq!(f.server.object("copy.txt").unwrap().data, "one");
    assert_eq!(copy(folder("a b/"), "moved/", true).await.unwrap(), 2);
    assert_eq!(
        f.server.keys(),
        ["copy.txt", "moved/sub/z.txt", "moved/x+y.txt"]
    );

    assert!(copy(folder("moved/"), "moved/inside/", true).await.is_err());
    assert!(copy(f.listed("copy.txt"), "copy.txt", true).await.is_err());
    // The listed version is gone, so nothing is copied or deleted.
    let stale = Item {
        etag: "0".repeat(32),
        ..f.listed("copy.txt")
    };
    let error = copy(stale, "new.txt", true).await.unwrap_err();
    assert!(error.explain().to_string().contains("changed"), "{error}");
    assert_eq!(f.server.keys().len(), 3);
}

#[tokio::test]
async fn a_source_that_changes_during_a_move_is_not_deleted() {
    let f = Fixture::new().await;
    f.server.put("old/a", "one");
    let slow = Fault::Delay { milliseconds: 300 };
    f.server.set_rules([Rule::new("HeadObject", slow)]);
    let connection = f.connect();
    // The first request takes longer than the others.
    connection.test(&never()).await.unwrap();
    let item = folder("old/");
    let (cancel, quiet) = (never(), quiet);
    let moving = connection.copy(&item, "new/", true, &quiet, &cancel);
    let changing = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        f.server.put("old/b", "added meanwhile");
    };
    let (result, ()) = tokio::join!(moving, changing);
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("nothing was deleted")
    );
    assert_eq!(f.server.keys(), ["new/a", "old/a", "old/b"]);
}

#[tokio::test]
async fn a_failed_copy_does_not_delete_the_source() {
    let f = Fixture::new().await;
    f.server.put("old/a", "one");
    f.server.put("old/b", "two");
    let denied = Fault::Error {
        status: 403,
        code: "AccessDenied".to_owned(),
    };
    f.server
        .set_rules([Rule::new("CopyObject", denied).after(1)]);
    let result = f
        .connect()
        .copy(&folder("old/"), "new/", true, &quiet, &never())
        .await;
    assert!(result.is_err());
    assert_eq!(f.server.keys(), ["new/a", "old/a", "old/b"]);
}

#[tokio::test]
async fn very_large_objects_are_copied_in_parts() {
    let f = Fixture::new().await;
    let contents = pattern(12 * MIB);
    let headers = BTreeMap::from([
        ("content-type".to_owned(), "video/mp4".to_owned()),
        ("cache-control".to_owned(), "no-store".to_owned()),
        ("x-amz-meta-a".to_owned(), "b".to_owned()),
    ]);
    f.server
        .put_object("big", Object::new(contents.clone().into(), headers.clone()));
    let listed = f.listed("big");
    let entry = Entry {
        key: listed.key,
        size: listed.size,
        modified: None,
        etag: listed.etag,
        relative: String::new(),
    };
    f.connect()
        .copy_in_parts(&entry, "copy", &never())
        .await
        .unwrap();
    let copy = f.server.object("copy").unwrap();
    assert!(copy.data == contents);
    assert_eq!(copy.headers, headers);

    f.server.set_rules([Rule::new(
        "CompleteMultipartUpload",
        Fault::Error {
            status: 400,
            code: "InvalidPart".to_owned(),
        },
    )]);
    assert!(
        f.connect()
            .copy_in_parts(&entry, "bad", &never())
            .await
            .is_err()
    );
    assert_eq!(f.server.unfinished_uploads(), 0);
}

#[tokio::test]
async fn names_are_checked_against_files_and_folders() {
    let f = Fixture::new().await;
    f.server.put("file", "x");
    f.server.put("dir/x", "x");
    f.server.put("file - Copy", "x");
    let connection = f.connect();
    for (name, exists) in [
        ("file", true),
        ("file/", true),
        ("dir", true),
        ("dir/", true),
        ("di", false),
    ] {
        assert_eq!(
            connection.name_exists(name, &never()).await.unwrap(),
            exists,
            "{name}"
        );
    }
    let free = |name: &'static str, is_folder| {
        let connection = connection.clone();
        async move {
            connection
                .free_copy_name(name, is_folder, &never())
                .await
                .unwrap()
        }
    };
    assert_eq!(free("file", false).await, "file - Copy (2)");
    assert_eq!(free("dir/", true).await, "dir - Copy/");
    assert_eq!(free("new", false).await, "new");

    connection
        .create_folder("a/new folder", &never())
        .await
        .unwrap();
    assert_eq!(f.server.object("a/new folder/").unwrap().data.len(), 0);
    assert!(connection.create_folder("dir", &never()).await.is_err());
    for wrong in ["/", "/a/new", "a//new"] {
        assert!(connection.create_folder(wrong, &never()).await.is_err());
    }
    assert!(f.server.object("a/new/").is_none());
}

#[tokio::test]
async fn temporary_links_work_without_credentials() {
    let f = Fixture::new().await;
    f.server.put("a b/ż+.txt", "contents");
    let connection = f.connect();
    let week = Duration::from_secs(7 * 24 * 60 * 60);
    let link = connection.temporary_link("a b/ż+.txt", week).await.unwrap();
    assert!(connection.temporary_link("a", week * 2).await.is_err());
    assert!(f.server.log().is_empty(), "the link is made on this PC");

    let rest = link.url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    let request = format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("contents"));
}

#[tokio::test]
async fn the_connection_test_names_the_problem() {
    let mut f = Fixture::new().await;
    f.connect().test(&never()).await.unwrap();
    for (id, secret, text) in [
        ("wrong", SECRET_KEY, "Access Key ID"),
        (ACCESS_KEY, "wrong", "Secret Access Key"),
    ] {
        let error = f
            .connect_as(id, secret)
            .unwrap()
            .test(&never())
            .await
            .unwrap_err();
        assert!(error.explain().to_string().contains(text), "{error}");
    }
    f.settings.bucket_profiles[0].bucket_name = "other".to_owned();
    let error = f.connect().test(&never()).await.unwrap_err();
    assert_eq!(error.code(), "NoSuchBucket");
}

#[test]
fn incomplete_or_unsafe_profiles_are_refused() {
    let credentials = Credentials::new("id", "secret");
    let profile = |account: &str, bucket: &str, endpoint: &str| BucketProfile {
        account_id: account.to_owned(),
        bucket_name: bucket.to_owned(),
        custom_endpoint: endpoint.to_owned(),
        ..BucketProfile::default()
    };
    let check = |profile: &BucketProfile, credentials: &Credentials| {
        client::validate(profile, credentials)
            .map(|url| url.to_string())
            .map_err(|e| e.to_string())
    };
    let good = profile("account", "bucket", "");
    assert_eq!(
        check(&good, &credentials).unwrap(),
        "https://account.r2.cloudflarestorage.com/"
    );
    for (bad, text) in [
        (profile("", "bucket", ""), "Account ID"),
        (profile("account", " ", ""), "bucket"),
        (profile("a", "bucket", "http://example.com"), "HTTPS"),
        (
            profile("a", "bucket", "http://127.0.0.1.example.com"),
            "HTTPS",
        ),
        (profile("a", "bucket", "ftp://127.0.0.1"), "HTTPS"),
        (profile("bad account", "bucket", ""), "valid address"),
    ] {
        let error = check(&bad, &credentials).unwrap_err();
        assert!(error.contains(text), "{error}");
    }
    assert!(check(&good, &Credentials::new("", "x")).is_err());
    assert!(check(&good, &Credentials::new("x", "")).is_err());
}

#[tokio::test]
async fn previews_read_only_what_they_need() {
    let f = Fixture::new().await;
    f.server.put("a.json", r#"{"a":1}"#);
    f.server.put("long.txt", vec![b'x'; 3 * MIB]);
    f.server.put("empty.txt", "");
    f.server.put("photo.png", "not really");
    let connection = f.connect();
    let preview = |key: &'static str, size: usize| {
        let connection = connection.clone();
        async move {
            connection
                .preview(key, size as u64, "", &never())
                .await
                .unwrap()
        }
    };
    let Preview::Text { text, .. } = preview("a.json", 7).await else {
        panic!()
    };
    assert_eq!(text, "{\n  \"a\": 1\n}");
    let Preview::Text {
        text, truncated, ..
    } = preview("long.txt", 3 * MIB).await
    else {
        panic!()
    };
    assert_eq!((text.len(), truncated), (MIB, true));
    let Preview::Text {
        text, truncated, ..
    } = preview("empty.txt", 0).await
    else {
        panic!()
    };
    assert_eq!((text.as_str(), truncated), ("", false));
    assert_eq!(
        preview("photo.png", 10).await,
        Preview::Image(b"not really".to_vec())
    );
    f.server.clear_log();
    assert!(matches!(
        preview("photo.png", 21 * MIB).await,
        Preview::None(_)
    ));
    assert!(matches!(preview("x.zip", 5).await, Preview::None(_)));
    assert!(f.server.log().is_empty());
}

/// The list may be older than the objects.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_counts_objects_as_they_are_now() {
    let f = Fixture::new().await;
    let cancel = CancellationToken::new();
    f.server.put("a.txt", "1");
    f.server.put("gone.txt", "1");
    let connection = f.connect();
    let listed = connection.list("", None, &cancel).await.unwrap().items;
    f.server.put("a.txt", "12345");
    let gone = listed.iter().find(|item| item.name == "gone.txt").unwrap();
    let only = connection
        .plan(std::slice::from_ref(gone), &|_| {}, &cancel)
        .await
        .unwrap();
    connection.delete(&only, &|_| {}, &cancel).await.unwrap();
    let plan = connection.plan(&listed, &|_| {}, &cancel).await.unwrap();
    assert_eq!((plan.entries.len(), plan.total_bytes), (1, 5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delete_that_was_sent_is_counted_although_it_is_cancelled() {
    let f = Fixture::new().await;
    f.server.put("a.txt", "1");
    f.server.set_rules([Rule::new(
        "DeleteObjects",
        Fault::Delay { milliseconds: 300 },
    )]);
    let cancel = CancellationToken::new();
    let connection = f.connect();
    let listed = connection.list("", None, &cancel).await.unwrap().items;
    let plan = connection.plan(&listed, &|_| {}, &cancel).await.unwrap();
    let stop = async {
        while f.server.count("DeleteObjects") == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(connection.delete(&plan, &|_| {}, &cancel), stop);
    assert_eq!(result.unwrap().count, 1);
    assert!(f.server.keys().is_empty());
}
