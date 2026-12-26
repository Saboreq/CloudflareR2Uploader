use std::{
    fs,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use fake_r2::faults::{Fault, Faults, Rule, slow_down};

use super::*;
use crate::download::{Answer, Ask, Downloaded, Existing};

fn answer(action: Existing, apply_to_all: bool, count: Arc<AtomicUsize>) -> Ask {
    Arc::new(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Answer {
                action,
                apply_to_all,
            }
        })
    })
}

impl Fixture {
    async fn download(&self, items: &[Item], existing: Existing, ask: Ask) -> Downloaded {
        let plan = self.plan(items).await;
        let target = self.path("out");
        fs::create_dir_all(&target).unwrap();
        self.connect()
            .download(&plan, &target, existing, ask, Arc::new(quiet), &never())
            .await
    }

    async fn download_with(&self, items: &[Item], existing: Existing) -> Downloaded {
        self.download(
            items,
            existing,
            answer(Existing::Skip, false, Arc::default()),
        )
        .await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_are_recreated() {
    let f = Fixture::new().await;
    for index in 0..40 {
        f.server
            .put(&format!("docs/sub/{index}.txt"), format!("file {index}"));
    }
    f.server.put("docs/empty/", "");
    f.server.put("docs/a?b/CON.txt", "odd");
    let result = f.download_with(&[folder("docs/")], Existing::Ask).await;
    assert_eq!(
        (result.count, result.failures.len(), result.renamed),
        (42, 0, 0)
    );
    assert_eq!(fs::read(f.path("out/docs/sub/7.txt")).unwrap(), b"file 7");
    assert_eq!(fs::read(f.path("out/docs/a_b/_CON.txt")).unwrap(), b"odd");
    assert!(f.path("out/docs/empty").is_dir());
    let object = f.server.object("docs/sub/7.txt").unwrap();
    let local = crate::download::modified(&f.path("out/docs/sub/7.txt")).unwrap();
    assert_eq!(local.timestamp(), object.modified.timestamp());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_two_objects_share_a_file() {
    let f = Fixture::new().await;
    for key in [
        "d/a.txt",
        "d/A.txt",
        "d/x:y",
        "d/x*y",
        "d/data",
        "d/data/inner",
    ] {
        f.server.put(key, key.to_owned());
    }
    let result = f.download_with(&[folder("d/")], Existing::Overwrite).await;
    assert_eq!(
        (result.count, result.failures.len()),
        (6, 0),
        "{:?}",
        result.failures
    );
    let names = f.names("out/d");
    assert_eq!(names.len(), 6, "{names:?}");
    let mut contents: Vec<String> = names
        .iter()
        .map(|name| fs::read_to_string(f.path("out/d").join(name)).unwrap())
        .collect();
    contents.sort();
    assert_eq!(
        contents,
        [
            "d/A.txt",
            "d/a.txt",
            "d/data",
            "d/data/inner",
            "d/x*y",
            "d/x:y"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_files_are_handled_as_chosen() {
    for (existing, contents, names) in [
        (Existing::Overwrite, "new", &["a.txt", "b.txt"][..]),
        (Existing::Skip, "old", &["a.txt", "b.txt"]),
        (Existing::Rename, "old", &["a (1).txt", "a.txt", "b.txt"]),
        (Existing::Ask, "old", &["a.txt", "b.txt"]),
    ] {
        let f = Fixture::new().await;
        f.server.put("a.txt", "new");
        f.server.put("b.txt", "b");
        f.file("out/a.txt", b"old");
        let items = [f.listed("a.txt"), f.listed("b.txt")];
        f.download_with(&items, existing).await;
        assert_eq!(
            fs::read_to_string(f.path("out/a.txt")).unwrap(),
            contents,
            "{existing:?}"
        );
        assert_eq!(f.names("out"), names, "{existing:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_answer_can_apply_to_all() {
    for (apply_to_all, expected) in [(true, 1), (false, 5)] {
        let f = Fixture::new().await;
        let mut items = Vec::new();
        for index in 0..5 {
            let name = format!("{index}.txt");
            f.server.put(&name, "new");
            f.file(&format!("out/{name}"), b"old");
            items.push(f.listed(&name));
        }
        let asked = Arc::<AtomicUsize>::default();
        let ask = answer(Existing::Rename, apply_to_all, asked.clone());
        let result = f.download(&items, Existing::Ask, ask).await;
        assert_eq!(asked.load(Ordering::Relaxed), expected);
        assert_eq!((result.count, result.renamed), (5, 5));
        assert_eq!(f.names("out").len(), 10);
    }
}

/// A renamed file must not take the name of another object in the same download.
#[tokio::test(flavor = "multi_thread")]
async fn renaming_avoids_names_that_are_still_to_come() {
    let f = Fixture::new().await;
    f.server.put("a.txt", "a");
    f.server.put("a (1).txt", "other");
    f.file("out/a.txt", b"mine");
    let items = [f.listed("a.txt"), f.listed("a (1).txt")];
    let result = f.download_with(&items, Existing::Rename).await;
    assert_eq!((result.count, result.renamed), (2, 1));
    assert_eq!(fs::read_to_string(f.path("out/a.txt")).unwrap(), "mine");
    assert_eq!(
        fs::read_to_string(f.path("out/a (1).txt")).unwrap(),
        "other"
    );
    assert_eq!(fs::read_to_string(f.path("out/a (2).txt")).unwrap(), "a");
}

#[tokio::test(flavor = "multi_thread")]
async fn incomplete_downloads_leave_the_old_file_and_nothing_else() {
    for fault in [Fault::WrongLength, slow_down(), Fault::Drop] {
        let f = Fixture::new().await;
        f.server.put("a.bin", pattern(200_000));
        f.file("out/a.bin", b"old");
        f.server.set_rules([Rule::new("GetObject", fault.clone())]);
        let result = f
            .download_with(&[f.listed("a.bin")], Existing::Overwrite)
            .await;
        assert_eq!((result.count, result.failures.len()), (0, 1), "{fault:?}");
        assert_eq!(fs::read(f.path("out/a.bin")).unwrap(), b"old");
        assert_eq!(f.names("out"), ["a.bin"]);
        assert_eq!(
            f.server.count("GetObject"),
            3,
            "temporary problems are repeated"
        );

        f.server
            .set_rules([Rule::new("GetObject", fault.clone()).times(1)]);
        let result = f
            .download_with(&[f.listed("a.bin")], Existing::Overwrite)
            .await;
        assert_eq!(result.count, 1, "{fault:?}");
        assert!(fs::read(f.path("out/a.bin")).unwrap() == pattern(200_000));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_removes_partial_files() {
    let f = Fixture::new().await;
    let mut items = Vec::new();
    for name in ["a", "b", "c", "d"] {
        f.server.put(name, pattern(500_000));
        items.push(f.listed(name));
    }
    f.file("out/a", b"old");
    f.server.set_faults(Faults {
        bytes_per_second: 100_000,
        rules: Vec::new(),
    });
    let plan = f.plan(&items).await;
    let cancel = never();
    let ask = answer(Existing::Skip, false, Arc::default());
    let connection = f.connect();
    let out = f.path("out");
    let job = connection.download(
        &plan,
        &out,
        Existing::Overwrite,
        ask,
        Arc::new(quiet),
        &cancel,
    );
    let stop = async {
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(
            f.names("out")
                .iter()
                .any(|name| name.ends_with(".r2partial"))
        );
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(job, stop);
    assert!(result.cancelled);
    assert_eq!(result.count, 0);
    assert_eq!(f.names("out"), ["a"]);
    assert_eq!(fs::read(f.path("out/a")).unwrap(), b"old");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_leftover_partial_file_is_not_touched() {
    let f = Fixture::new().await;
    f.server.put("a.txt", "new");
    f.file("out/a.txt.r2partial", b"someone else's");
    let result = f.download_with(&[f.listed("a.txt")], Existing::Ask).await;
    assert_eq!(result.count, 1);
    assert_eq!(f.names("out"), ["a.txt", "a.txt.r2partial"]);
    assert_eq!(
        fs::read(f.path("out/a.txt.r2partial")).unwrap(),
        b"someone else's"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_appears_during_the_download_is_not_replaced() {
    let f = Fixture::new().await;
    f.server.put("a.txt", "new");
    f.server
        .set_rules([Rule::new("GetObject", Fault::Delay { milliseconds: 300 })]);
    fs::create_dir_all(f.path("out")).unwrap();
    let items = [f.listed("a.txt")];
    let create = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        f.file("out/a.txt", b"mine");
    };
    let (result, ()) = tokio::join!(f.download_with(&items, Existing::Rename), create);
    assert_eq!((result.count, result.renamed), (1, 1));
    assert_eq!(fs::read(f.path("out/a.txt")).unwrap(), b"mine");
    assert_eq!(fs::read(f.path("out/a (1).txt")).unwrap(), b"new");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_single_download_replaces_the_chosen_file() {
    let f = Fixture::new().await;
    f.server.put("a.bin", pattern(300_000));
    let target = f.file("out/chosen.bin", b"old");
    let plan = f.plan(&[f.listed("a.bin")]).await;
    let connection = f.connect();
    let report = Arc::new(quiet);
    connection
        .download_file(&plan.entries[0], &target, report.clone(), &never())
        .await
        .unwrap();
    assert!(fs::read(&target).unwrap() == pattern(300_000));

    f.server
        .set_rules([Rule::new("GetObject", Fault::WrongLength)]);
    let result = connection
        .download_file(&plan.entries[0], &target, report, &never())
        .await;
    assert!(result.is_err());
    assert!(fs::read(&target).unwrap() == pattern(300_000));
    assert_eq!(f.names("out"), ["chosen.bin"]);
}

/// An object may be called like the partial file of another one.
#[tokio::test(flavor = "multi_thread")]
async fn partial_files_never_take_the_name_of_another_object() {
    let f = Fixture::new().await;
    let contents = pattern(2 * MIB);
    f.server.put("d/a.bin", contents.clone());
    f.server.put("d/a.bin.r2partial", "leftover");
    f.server.set_faults(Faults {
        bytes_per_second: 8 * MIB as u64,
        rules: Vec::new(),
    });
    let result = f.download_with(&[folder("d/")], Existing::Overwrite).await;
    assert_eq!((result.count, result.failures.len()), (2, 0));
    assert_eq!(f.names("out/d"), ["a.bin", "a.bin.r2partial"]);
    assert!(fs::read(f.path("out/d/a.bin")).unwrap() == contents);
    assert_eq!(
        fs::read(f.path("out/d/a.bin.r2partial")).unwrap(),
        b"leftover"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_renamed_file_does_not_take_the_name_of_a_folder() {
    let f = Fixture::new().await;
    f.server.put("d/report", "file");
    f.server.put("d/report (1)/a.txt", "inside");
    f.file("out/d/report", b"mine");
    let result = f.download_with(&[folder("d/")], Existing::Rename).await;
    assert_eq!(
        (result.count, result.renamed),
        (2, 1),
        "{:?}",
        result.failures
    );
    assert_eq!(
        f.names("out/d"),
        ["report", "report (1)/a.txt", "report (2)"]
    );
}

/// An order to overwrite covers only the files the user could know about.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_appears_during_the_download_is_not_overwritten() {
    let f = Fixture::new().await;
    f.server.put("d/new.txt", "from the bucket");
    f.server.put("d/old.txt", "from the bucket");
    f.file("out/d/old.txt", b"mine");
    let slow = Fault::Delay { milliseconds: 500 };
    f.server.set_rules([Rule::new("GetObject", slow)]);
    let selection = [folder("d/")];
    let path = f.path("out/d/new.txt");
    let appear = async {
        while f.server.count("GetObject") < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        fs::write(&path, b"somebody else's").unwrap();
    };
    let download = f.download_with(&selection, Existing::Overwrite);
    let (result, ()) = tokio::join!(download, appear);
    assert_eq!((result.count, result.failures.len()), (1, 1));
    assert_eq!(result.failures[0].key, "d/new.txt");
    assert!(result.failures[0].message.contains("unexpected local file"));
    assert_eq!(
        fs::read(f.path("out/d/new.txt")).unwrap(),
        b"somebody else's"
    );
    assert_eq!(
        fs::read(f.path("out/d/old.txt")).unwrap(),
        b"from the bucket"
    );
    assert_eq!(f.names("out/d"), ["new.txt", "old.txt"]);
}
