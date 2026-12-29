use std::{
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use fake_r2::faults::{Fault, Rule, slow_down};
use uploader_core::{settings::OverwriteBehavior, upload_state::UploadStateStore};

use super::*;
use crate::{
    queue::{Added, Item, Queue, Scan, Status},
    upload::{Ask, Decision},
};

struct Uploads {
    fixture: Fixture,
    queue: Queue,
    finished: Arc<Mutex<Vec<Item>>>,
    questions: Arc<AtomicUsize>,
    decision: Decision,
}

async fn uploads() -> Uploads {
    let fixture = Fixture::new().await;
    let finished = Arc::<Mutex<Vec<Item>>>::default();
    let sink = finished.clone();
    let queue = Queue::new(
        tokio::runtime::Handle::current(),
        Arc::new(UploadStateStore::new(fixture.path("state"))),
        fixture.log.clone(),
        || {},
        move |item| sink.lock().unwrap().push(item),
    );
    Uploads {
        fixture,
        queue,
        finished,
        questions: Arc::default(),
        decision: Decision::Skip,
    }
}

impl Uploads {
    fn add(&self, name: &str, contents: &[u8]) -> u64 {
        let path = self.fixture.file(name, contents);
        self.queue.add(Scan::of(&[path]), &self.fixture.settings);
        let changes = self.queue.take_changes();
        *changes.order.unwrap().last().unwrap()
    }

    fn start(&self) -> bool {
        let (questions, decision) = (self.questions.clone(), self.decision);
        let ask: Ask = Arc::new(move |_| {
            questions.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move { decision })
        });
        self.queue
            .start(self.fixture.connect(), &self.fixture.settings, ask)
    }

    async fn run(&self) {
        assert!(self.start());
        self.queue.wait_until_idle().await;
    }

    fn item(&self, id: u64) -> Item {
        self.queue.item(id).unwrap()
    }

    fn status(&self, id: u64) -> Status {
        self.item(id).status
    }

    /// Waits for a condition that the upload reaches by itself.
    async fn until(&self, what: &str, condition: impl Fn() -> bool) {
        for _ in 0..1000 {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never happened: {what}");
    }

    fn states(&self) -> usize {
        self.fixture.names("state").len()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_small_file_is_uploaded_and_checked() {
    let u = uploads().await;
    let id = u.add("zażółć 1.txt", b"hello");
    u.run().await;
    let item = u.item(id);
    assert_eq!(item.status, Status::Completed, "{}", item.error);
    let object = u.fixture.server.object("zażółć 1.txt").unwrap();
    assert_eq!(&object.data[..], b"hello");
    assert_eq!(object.headers["content-type"], "text/plain");
    assert_eq!(
        item.public_url.as_deref(),
        Some("https://cdn.example.com/za%C5%BC%C3%B3%C5%82%C4%87%201.txt")
    );
    assert_eq!(
        u.fixture.server.log(),
        ["HeadObject", "PutObject", "HeadObject"]
    );
    assert_eq!(u.finished.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_file_is_uploaded() {
    let u = uploads().await;
    let id = u.add("empty.bin", b"");
    u.run().await;
    assert_eq!(u.status(id), Status::Completed, "{}", u.item(id).error);
    assert_eq!(u.fixture.server.object("empty.bin").unwrap().data.len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_file_is_uploaded_in_parts() {
    let u = uploads().await;
    let contents = pattern(17 * MIB + 3);
    let id = u.add("big.zip", &contents);
    u.run().await;
    let item = u.item(id);
    assert_eq!(item.status, Status::Completed, "{}", item.error);
    assert_eq!(
        (item.parts_done, item.parts, item.done),
        (4, 4, contents.len() as u64)
    );
    let object = u.fixture.server.object("big.zip").unwrap();
    assert!(object.data == contents);
    assert_eq!(object.headers["content-type"], "application/zip");
    assert_eq!(u.fixture.server.unfinished_uploads(), 0);
    assert_eq!(u.states(), 0, "saved progress is removed");
}

/// The rule that matters most: no "Completed" without a matching object.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_does_not_match_is_never_complete() {
    for (fault, verify_etag, expected) in [
        (Fault::WrongLength, true, Status::Failed),
        (Fault::WrongLength, false, Status::Failed),
        (Fault::WrongEtag, true, Status::Failed),
        (Fault::WrongEtag, false, Status::Completed),
        (
            Fault::Error {
                status: 403,
                code: String::new(),
            },
            true,
            Status::Failed,
        ),
        (
            Fault::Error {
                status: 404,
                code: String::new(),
            },
            true,
            Status::Failed,
        ),
    ] {
        for contents in [pattern(100), pattern(9 * MIB)] {
            let mut u = uploads().await;
            u.fixture.settings.verify_etag_after_upload = verify_etag;
            u.fixture.settings.overwrite_behavior = OverwriteBehavior::Overwrite.stored();
            u.fixture
                .server
                .set_rules([Rule::new("HeadObject", fault.clone())]);
            let id = u.add("a.bin", &contents);
            u.run().await;
            let item = u.item(id);
            assert_eq!(
                item.status,
                expected,
                "{fault:?} {verify_etag} {}",
                contents.len()
            );
            assert_eq!(
                item.error.contains("could not be verified"),
                expected == Status::Failed
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_etag_from_the_upload_itself_is_noticed() {
    let u = uploads().await;
    u.fixture
        .server
        .set_rules([Rule::new("CompleteMultipartUpload", Fault::WrongEtag)]);
    let id = u.add("a.bin", &pattern(9 * MIB));
    u.run().await;
    assert_eq!(u.status(id), Status::Failed);
}

#[tokio::test(flavor = "multi_thread")]
async fn temporary_problems_are_repeated() {
    for fault in [slow_down(), Fault::Drop, Fault::LoseAnswer] {
        let u = uploads().await;
        u.fixture.server.set_rules([
            Rule::new("PutObject", fault.clone()).times(2),
            Rule::new("UploadPart", fault.clone()).after(1).times(2),
        ]);
        let small = u.add("small.bin", &pattern(300_000));
        let large_contents = pattern(11 * MIB);
        let large = u.add("large.bin", &large_contents);
        u.run().await;
        for id in [small, large] {
            let item = u.item(id);
            assert_eq!(item.status, Status::Completed, "{fault:?}: {}", item.error);
            assert_eq!(item.retries, 2, "{fault:?}");
        }
        assert!(u.fixture.server.object("large.bin").unwrap().data == large_contents);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn permanent_problems_are_explained_and_the_queue_goes_on() {
    let u = uploads().await;
    let denied = Fault::Error {
        status: 403,
        code: "AccessDenied".to_owned(),
    };
    u.fixture
        .server
        .set_rules([Rule::new("PutObject", denied).times(1)]);
    let first = u.add("1.txt", b"1");
    let second = u.add("2.txt", b"2");
    u.run().await;
    let item = u.item(first);
    assert_eq!((item.status, item.retries), (Status::Failed, 0));
    assert!(item.error.starts_with("Access denied. "), "{}", item.error);
    assert_eq!(item.error_code, "AccessDenied");
    assert!(item.technical.contains("HTTP status: 403"));
    assert!(!item.technical.contains(SECRET_KEY));
    assert_eq!(u.status(second), Status::Completed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_large_file_continues_where_it_stopped() {
    let u = uploads().await;
    let contents = pattern(22 * MIB);
    let denied = Fault::Error {
        status: 403,
        code: "AccessDenied".to_owned(),
    };
    u.fixture
        .server
        .set_rules([Rule::new("UploadPart", denied).after(2).times(1)]);
    let id = u.add("big.bin", &contents);
    u.run().await;
    assert_eq!(u.status(id), Status::Failed);
    let sent = u.fixture.server.count("UploadPart") - 1;
    assert_eq!(u.states(), 1);

    u.fixture.server.set_rules([]);
    u.fixture.server.clear_log();
    assert_eq!(u.queue.retry_failed(), 1);
    u.run().await;
    assert_eq!(u.status(id), Status::Completed, "{}", u.item(id).error);
    assert_eq!(u.fixture.server.count("CreateMultipartUpload"), 0);
    assert_eq!(u.fixture.server.count("UploadPart"), 5 - sent);
    assert!(u.fixture.server.object("big.bin").unwrap().data == contents);
}

/// The saved list is only a hint. R2 decides which parts exist.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_r2_dropped_starts_over() {
    let u = uploads().await;
    let contents = pattern(11 * MIB);
    let denied = Fault::Error {
        status: 403,
        code: "AccessDenied".to_owned(),
    };
    u.fixture
        .server
        .set_rules([Rule::new("CompleteMultipartUpload", denied).times(1)]);
    let id = u.add("big.bin", &contents);
    u.run().await;
    assert_eq!(u.status(id), Status::Failed);

    let gone = Fault::Error {
        status: 404,
        code: "NoSuchUpload".to_owned(),
    };
    u.fixture.server.set_rules([Rule::new("ListParts", gone)]);
    u.fixture.server.clear_log();
    u.queue.retry(&[id]);
    u.run().await;
    assert_eq!(u.status(id), Status::Completed, "{}", u.item(id).error);
    assert_eq!(u.fixture.server.count("UploadPart"), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_keeps_or_removes_the_parts() {
    for keep in [true, false] {
        let u = uploads().await;
        let slow = Fault::Delay {
            milliseconds: 60_000,
        };
        u.fixture
            .server
            .set_rules([Rule::new("UploadPart", slow).after(2)]);
        let id = u.add("big.bin", &pattern(22 * MIB));
        let waiting = u.add("later.txt", b"x");
        assert!(u.start());
        u.until("two parts are done", || u.item(id).parts_done == 2)
            .await;
        u.queue.stop(keep);
        u.queue.wait_until_idle().await;
        assert_eq!(u.status(id), Status::Cancelled);
        assert_eq!(u.status(waiting), Status::Cancelled);
        assert_eq!(u.states(), usize::from(keep));
        assert_eq!(u.fixture.server.unfinished_uploads(), usize::from(keep));

        u.fixture.server.set_rules([]);
        u.fixture.server.clear_log();
        u.queue.retry(&[id]);
        u.run().await;
        assert_eq!(u.status(id), Status::Completed, "{}", u.item(id).error);
        assert_eq!(
            u.fixture.server.count("UploadPart"),
            if keep { 3 } else { 5 }
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_file_can_be_cancelled_or_removed_while_the_others_go_on() {
    let u = uploads().await;
    let slow = Fault::Delay {
        milliseconds: 60_000,
    };
    u.fixture
        .server
        .set_rules([Rule::new("PutObject", slow).times(2)]);
    let ids = ["1", "2", "3", "4"].map(|name| u.add(name, b"x"));
    assert!(u.start());
    u.until("1 is sent", || u.fixture.server.count("PutObject") == 1)
        .await;
    u.queue.cancel(ids[0], false);
    u.queue.cancel(ids[2], false);
    u.until("2 is sent", || u.fixture.server.count("PutObject") == 2)
        .await;
    u.queue.remove(ids[1], false);
    u.queue.wait_until_idle().await;
    assert_eq!(u.status(ids[0]), Status::Cancelled);
    assert!(u.queue.item(ids[1]).is_none());
    assert_eq!(u.status(ids[2]), Status::Cancelled);
    assert_eq!(u.status(ids[3]), Status::Completed);
}

#[tokio::test(flavor = "multi_thread")]
async fn pausing_finishes_running_parts_and_starts_no_new_ones() {
    let mut u = uploads().await;
    u.fixture.settings.parallel_parts = 2;
    let slow = Fault::Delay { milliseconds: 150 };
    u.fixture.server.set_rules([Rule::new("UploadPart", slow)]);
    let id = u.add("big.bin", &pattern(27 * MIB));
    assert!(u.start());
    u.until("parts are being sent", || {
        u.fixture.server.count("UploadPart") >= 2
    })
    .await;
    u.queue.pause();
    assert!(u.queue.is_paused());
    u.until("the file is paused", || u.status(id) == Status::Paused)
        .await;
    let sent = u.fixture.server.count("UploadPart");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(u.fixture.server.count("UploadPart"), sent);
    assert_eq!(
        u.item(id).parts_done as usize,
        sent,
        "running parts were kept"
    );
    assert!(u.queue.is_running());

    u.queue.resume();
    u.queue.wait_until_idle().await;
    assert_eq!(u.status(id), Status::Completed, "{}", u.item(id).error);
    assert_eq!(u.fixture.server.count("UploadPart"), 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_queue_can_be_stopped() {
    let u = uploads().await;
    let slow = Fault::Delay { milliseconds: 100 };
    u.fixture.server.set_rules([Rule::new("PutObject", slow)]);
    let first = u.add("1", b"x");
    let second = u.add("2", b"x");
    assert!(u.start());
    u.until("1 is sent", || u.fixture.server.count("PutObject") == 1)
        .await;
    u.queue.pause();
    u.until("1 finishes", || u.status(first) == Status::Completed)
        .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(u.fixture.server.count("PutObject"), 1);
    u.queue.stop(true);
    u.queue.wait_until_idle().await;
    assert_eq!(u.status(second), Status::Cancelled);
    assert!(!u.queue.is_paused());
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_objects_are_handled_as_chosen() {
    use {Decision as D, OverwriteBehavior as B};
    for (behavior, decision, asked, status, old, new_key) in [
        (B::Overwrite, D::Skip, 0, Status::Completed, "new", "a.txt"),
        (B::Skip, D::Overwrite, 0, Status::Skipped, "old", "a.txt"),
        (B::Rename, D::Skip, 0, Status::Completed, "old", "a (2).txt"),
        (B::Ask, D::Overwrite, 1, Status::Completed, "new", "a.txt"),
        (B::Ask, D::Skip, 1, Status::Skipped, "old", "a.txt"),
        (B::Ask, D::Rename, 1, Status::Completed, "old", "a (2).txt"),
        (B::Ask, D::CancelAll, 1, Status::Cancelled, "old", "a.txt"),
    ] {
        let mut u = uploads().await;
        u.fixture.settings.overwrite_behavior = behavior.stored();
        u.decision = decision;
        u.fixture.server.put("a.txt", "old");
        u.fixture.server.put("a (1).txt", "other");
        let id = u.add("a.txt", b"new");
        let next = u.add("b.txt", b"b");
        u.run().await;
        let item = u.item(id);
        assert_eq!(
            (item.status, item.key.as_str()),
            (status, new_key),
            "{behavior:?} {decision:?}"
        );
        assert_eq!(u.questions.load(Ordering::Relaxed), asked);
        assert_eq!(u.fixture.server.object("a.txt").unwrap().data, old);
        assert_eq!(u.fixture.server.object("a (1).txt").unwrap().data, "other");
        let goes_on = decision != D::CancelAll;
        assert_eq!(u.status(next) == Status::Completed, goes_on);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_changed_is_not_uploaded_until_retried() {
    let u = uploads().await;
    let id = u.add("a.txt", b"one");
    u.fixture.file("a.txt", b"other");
    u.run().await;
    let item = u.item(id);
    assert_eq!(item.status, Status::Failed);
    assert!(item.error.contains("changed on disk"), "{}", item.error);
    assert!(u.fixture.server.keys().is_empty());

    u.queue.retry(&[id]);
    u.run().await;
    assert_eq!(u.status(id), Status::Completed);
    assert_eq!(u.fixture.server.object("a.txt").unwrap().data, "other");

    let gone = u.add("gone.txt", b"x");
    std::fs::remove_file(u.fixture.path("gone.txt")).unwrap();
    u.run().await;
    assert!(
        u.item(gone).error.contains("not found"),
        "{}",
        u.item(gone).error
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_changes_during_the_upload_fails() {
    for size in [100, 9 * MIB] {
        let u = uploads().await;
        let slow = Fault::Delay { milliseconds: 300 };
        u.fixture.server.set_rules([
            Rule::new("PutObject", slow.clone()),
            Rule::new("UploadPart", slow),
        ]);
        let id = u.add("a.bin", &pattern(size));
        assert!(u.start());
        u.until("it starts", || {
            let server = &u.fixture.server;
            server.count("PutObject") + server.count("UploadPart") > 0
        })
        .await;
        let file = std::fs::File::options()
            .append(true)
            .open(u.fixture.path("a.bin"));
        #[cfg(windows)]
        {
            assert!(file.is_err(), "Windows keeps other programs from writing");
            u.queue.wait_until_idle().await;
            assert_eq!(u.status(id), Status::Completed);
            let file = std::fs::File::options()
                .append(true)
                .open(u.fixture.path("a.bin"));
            assert!(file.is_ok(), "the file is free after the upload");
        }
        #[cfg(not(windows))]
        {
            std::io::Write::write_all(&mut file.unwrap(), b"more").unwrap();
            u.queue.wait_until_idle().await;
            assert_eq!(u.status(id), Status::Failed);
        }
    }
}

/// A paused upload lets other programs change the file, and notices it.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_changes_during_a_pause_fails() {
    let u = uploads().await;
    let slow = Fault::Delay { milliseconds: 100 };
    u.fixture.server.set_rules([Rule::new("UploadPart", slow)]);
    let id = u.add("a.bin", &pattern(40 * MIB));
    assert!(u.start());
    u.until("parts are sent", || {
        u.fixture.server.count("UploadPart") > 0
    })
    .await;
    u.queue.pause();
    u.until("it is paused", || u.status(id) == Status::Paused)
        .await;
    // The last parts still finish.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let mut file = std::fs::File::options()
        .append(true)
        .open(u.fixture.path("a.bin"))
        .unwrap();
    std::io::Write::write_all(&mut file, b"more").unwrap();
    drop(file);
    u.queue.resume();
    u.queue.wait_until_idle().await;
    assert_eq!(u.status(id), Status::Failed);
    assert!(u.fixture.server.object("a.bin").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn one_file_has_one_path() {
    let u = uploads().await;
    let path = u.fixture.file("dir/a.txt", b"x");
    let scan = Scan::of(std::slice::from_ref(&path));
    assert_eq!(scan.files[0].0.path, std::path::absolute(&path).unwrap());
    let text = path.to_str().unwrap();
    #[allow(unused_mut)]
    let mut same = vec![path.clone(), text.replace("dir", "./dir").into()];
    #[cfg(windows)]
    same.extend([
        text.replace('\\', "/").into(),
        text.replace("dir", r"dir\..\dir").into(),
        text.to_uppercase().into(),
        // Windows opens long paths only without "." and ".." in them, and Rust sees to that.
        text.replace("dir", &format!(r"{}dir", r"dir\..\".repeat(60)))
            .into(),
    ]);
    let scan = Scan::of(&same);
    assert_eq!((scan.files.len(), scan.unreadable.len()), (same.len(), 0));
    let added = u.queue.add(scan, &u.fixture.settings);
    assert_eq!((added.added, added.duplicates), (1, same.len() - 1));
}

#[cfg(windows)]
#[test]
fn a_relative_path_becomes_absolute() {
    let file = crate::upload::LocalFile::read(std::path::Path::new("Cargo.toml")).unwrap();
    let expected = std::env::current_dir().unwrap().join("Cargo.toml");
    assert_eq!(file.path, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_and_destinations_make_the_keys() {
    let mut u = uploads().await;
    u.fixture.file("photos/2026/one.jpg", b"1");
    u.fixture.file("photos/two.jpg", b"2");
    let paths = [
        u.fixture.path("photos"),
        u.fixture.path("photos/two.jpg"),
        u.fixture.path("no"),
    ];
    u.fixture.settings.key_prefix = "base".to_owned();
    let scan = Scan::of(&paths);
    assert_eq!(scan.unreadable, [u.fixture.path("no")]);
    let added = u.queue.add(scan, &u.fixture.settings);
    assert_eq!(
        added,
        Added {
            added: 2,
            duplicates: 1
        }
    );
    let keys = || -> Vec<String> {
        let changes = u.queue.take_changes();
        changes.items.into_iter().map(|item| item.key).collect()
    };
    assert_eq!(keys(), ["base/photos/2026/one.jpg", "base/photos/two.jpg"]);
    let mut settings = u.fixture.settings.clone();
    settings.preserve_folder_structure = false;
    settings.key_prefix.clear();
    u.queue
        .set_destination(&settings, Some("ignored for two files"));
    assert_eq!(keys(), ["one.jpg", "two.jpg"]);

    let first = u.queue.take_changes();
    assert!(first.items.is_empty() && first.order.is_none());
    u.queue.remove(1, false);
    u.queue.set_destination(&settings, Some("x/renamed.jpg"));
    assert_eq!(keys(), ["x/renamed.jpg"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn totals_and_a_second_run_include_new_files() {
    let u = uploads().await;
    u.add("1", &pattern(1000));
    u.run().await;
    let id = u.add("2", &pattern(3000));
    let totals = u.queue.totals();
    assert_eq!(
        (totals.done, totals.total, totals.completed, totals.queued),
        (1000, 4000, 1, 1)
    );
    assert_eq!(totals.fraction(), 0.25);
    u.run().await;
    assert_eq!(u.status(id), Status::Completed);
    assert_eq!(u.queue.totals().completed, 2);
    u.queue.clear_completed();
    assert_eq!(u.queue.take_changes().order, Some(vec![]));
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_keys_and_buckets_are_named() {
    let mut u = uploads().await;
    let ask: Ask = Arc::new(|_| Box::pin(async { Decision::Skip }));
    let id = u.add("a.txt", b"x");
    let connection = u.fixture.connect_as(ACCESS_KEY, "wrong").unwrap();
    u.fixture.settings.overwrite_behavior = OverwriteBehavior::Overwrite.stored();
    u.queue.start(connection, &u.fixture.settings, ask);
    u.queue.wait_until_idle().await;
    assert!(
        u.item(id).error.contains("Secret Access Key"),
        "{}",
        u.item(id).error
    );

    u.fixture.settings.bucket_profiles[0].bucket_name = "missing".to_owned();
    u.queue.retry(&[id]);
    u.run().await;
    assert!(
        u.item(id).error.contains("bucket does not exist"),
        "{}",
        u.item(id).error
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_taken_during_a_pause_is_noticed() {
    for after in [
        Rule::new("HeadObject", Fault::Delay { milliseconds: 200 }).after(2),
        Rule::new("PutObject", Fault::Delay { milliseconds: 200 }),
    ] {
        let mut u = uploads().await;
        u.fixture.settings.overwrite_behavior = OverwriteBehavior::Skip.stored();
        let checking = after.operation == "HeadObject";
        u.fixture.server.set_rules([after]);
        u.add("1.txt", b"1");
        let id = u.add("2.txt", b"new");
        assert!(u.start());
        // Once between the files, and once during the check of the second file.
        let (operation, count) = if checking {
            ("HeadObject", 3)
        } else {
            ("PutObject", 1)
        };
        u.until("the moment comes", || {
            u.fixture.server.count(operation) == count
        })
        .await;
        u.queue.pause();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(u.fixture.server.count("PutObject"), 1);
        u.fixture.server.put("2.txt", "someone else's");
        u.queue.resume();
        u.queue.wait_until_idle().await;
        assert_eq!(u.status(id), Status::Skipped);
        assert_eq!(
            u.fixture.server.object("2.txt").unwrap().data,
            "someone else's"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_removed_while_it_is_checked_is_still_reported() {
    let u = uploads().await;
    let slow = Fault::Delay { milliseconds: 300 };
    u.fixture.server.set_rules([Rule::new("PutObject", slow)]);
    let id = u.add("a.txt", b"x");
    assert!(u.start());
    u.until("it is sent", || u.fixture.server.count("PutObject") == 1)
        .await;
    u.queue.remove(id, false);
    assert!(u.queue.item(id).is_none());
    assert_eq!(u.queue.take_changes().order, Some(vec![]));
    // The same file can be added again at once.
    let again = u.add("a.txt", b"x");
    // The run may have ended before the file was added.
    u.start();
    u.queue.wait_until_idle().await;
    let finished: Vec<_> = u
        .finished
        .lock()
        .unwrap()
        .iter()
        .map(|i| (i.id, i.status))
        .collect();
    assert_eq!(
        finished,
        [(id, Status::Cancelled), (again, Status::Completed)]
    );
}

/// `wait_until_idle` decides whether the app may exit.
#[tokio::test(flavor = "multi_thread")]
async fn ending_and_starting_runs_do_not_mix() {
    let u = uploads().await;
    for round in 0..200 {
        let id = u.add(&format!("{round}.txt"), b"");
        while !u.start() {
            assert!(u.queue.is_running());
            tokio::task::yield_now().await;
            if u.item(id).status.is_finished() {
                break;
            }
        }
        u.queue.wait_until_idle().await;
        assert_eq!(u.status(id), Status::Completed);
        assert!(!u.queue.is_running());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_at_the_very_end_is_recovered() {
    let u = uploads().await;
    u.fixture
        .server
        .set_rules([Rule::new("CompleteMultipartUpload", Fault::LoseAnswer).times(1)]);
    let id = u.add("big.bin", &pattern(9 * MIB));
    u.run().await;
    assert_eq!(u.status(id), Status::Completed, "{}", u.item(id).error);
    assert_eq!(u.states(), 0);

    // Another object under the same name must not count.
    let gone = Fault::Error {
        status: 404,
        code: "NoSuchUpload".to_owned(),
    };
    u.fixture
        .server
        .set_rules([Rule::new("CompleteMultipartUpload", gone)]);
    let id = u.add("other.bin", &pattern(9 * MIB));
    u.run().await;
    assert_eq!(u.status(id), Status::Failed);
}

/// Uploads a file while somebody else creates an object with the same name after the first check.
async fn name_taken_late(
    size: usize,
    policy: OverwriteBehavior,
    decision: Decision,
) -> (Uploads, u64) {
    let mut u = uploads().await;
    u.fixture.settings.overwrite_behavior = policy.stored();
    u.decision = decision;
    let id = u.add("a.bin", &pattern(size));
    let sending = if size > 8 * MIB {
        "UploadPart"
    } else {
        "PutObject"
    };
    let slow = Fault::Delay { milliseconds: 300 };
    u.fixture
        .server
        .set_rules([Rule::new(sending, slow).times(1)]);
    assert!(u.start());
    u.until("it is sent", || u.fixture.server.count(sending) > 0)
        .await;
    u.fixture.server.put("a.bin", "someone else's");
    u.queue.wait_until_idle().await;
    (u, id)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_taken_during_the_transfer_is_never_overwritten() {
    for size in [1000, 9 * MIB] {
        let (u, id) = name_taken_late(size, OverwriteBehavior::Skip, Decision::CancelAll).await;
        assert_eq!(u.status(id), Status::Skipped);
        assert_eq!(
            u.fixture.server.object("a.bin").unwrap().data,
            "someone else's"
        );
        assert_eq!((u.states(), u.fixture.server.unfinished_uploads()), (0, 0));

        let (u, id) = name_taken_late(size, OverwriteBehavior::Rename, Decision::CancelAll).await;
        assert_eq!(u.status(id), Status::Completed);
        assert_eq!(
            u.fixture.server.object("a.bin").unwrap().data,
            "someone else's"
        );
        assert_eq!(
            u.fixture.server.object("a (1).bin").unwrap().data.len(),
            size
        );
        assert_eq!((u.states(), u.fixture.server.unfinished_uploads()), (0, 0));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn agreeing_to_overwrite_does_not_send_the_parts_again() {
    let (u, id) = name_taken_late(9 * MIB, OverwriteBehavior::Ask, Decision::Overwrite).await;
    assert_eq!(u.status(id), Status::Completed);
    assert_eq!(
        u.fixture.server.object("a.bin").unwrap().data.len(),
        9 * MIB
    );
    assert_eq!(u.fixture.server.count("UploadPart"), 2);
    assert_eq!(u.fixture.server.count("CreateMultipartUpload"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_at_the_question_keeps_the_parts() {
    let (u, id) = name_taken_late(9 * MIB, OverwriteBehavior::Ask, Decision::CancelAll).await;
    assert_eq!(u.status(id), Status::Cancelled);
    assert_eq!((u.states(), u.fixture.server.unfinished_uploads()), (1, 1));
}

/// The condition must not turn our own upload, whose answer was lost, into a conflict.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_is_not_a_conflict() {
    let u = uploads().await;
    u.fixture
        .server
        .set_rules([Rule::new("PutObject", Fault::LoseAnswer).times(1)]);
    let id = u.add("a.txt", b"mine");
    u.run().await;
    assert_eq!(u.status(id), Status::Completed, "{}", u.item(id).error);
    assert_eq!(u.fixture.server.keys(), ["a.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn choosing_another_bucket_does_not_redirect_a_running_upload() {
    let mut u = uploads().await;
    u.fixture.settings.key_prefix = "releases".to_owned();
    let slow = Fault::Delay { milliseconds: 200 };
    u.fixture.server.set_rules([Rule::new("PutObject", slow)]);
    let one = u.add("one.bin", b"1");
    let two = u.add("two.bin", b"2");
    assert!(u.start());
    u.until("it is sent", || u.fixture.server.count("PutObject") == 1)
        .await;

    let mut other = u.fixture.settings.clone();
    other.key_prefix.clear();
    let mut profile = other.active_profile().clone();
    profile.id = "another".to_owned();
    profile.bucket_name = "another-bucket".to_owned();
    other.active_bucket_profile_id = profile.id.clone();
    other.bucket_profiles.push(profile);
    u.queue.set_destination(&other, None);
    let first = std::mem::replace(&mut u.fixture.settings, other.clone());
    let three = u.add("three.bin", b"3");
    u.queue.wait_until_idle().await;
    assert_eq!(
        (u.status(one), u.status(two)),
        (Status::Completed, Status::Completed)
    );
    assert_eq!(
        u.fixture.server.keys(),
        ["releases/one.bin", "releases/two.bin"]
    );
    let item = u.item(three);
    assert_eq!(
        (item.status, item.bucket.as_str()),
        (Status::Queued, "another-bucket")
    );

    // Without a running upload, all waiting files go where the page says.
    u.queue.set_destination(&first, None);
    assert_eq!(u.item(three).key, "releases/three.bin");
    u.fixture.settings = first;
    u.run().await;
    assert_eq!(u.status(three), Status::Completed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_policy_applies_to_the_files_that_follow() {
    let mut u = uploads().await;
    u.fixture.settings.overwrite_behavior = OverwriteBehavior::Overwrite.stored();
    u.fixture.server.put("two.bin", "older");
    let slow = Fault::Delay { milliseconds: 200 };
    u.fixture.server.set_rules([Rule::new("PutObject", slow)]);
    u.add("one.bin", b"1");
    let two = u.add("two.bin", b"2");
    assert!(u.start());
    u.until("it is sent", || u.fixture.server.count("PutObject") == 1)
        .await;
    u.fixture.settings.overwrite_behavior = OverwriteBehavior::Skip.stored();
    u.queue.set_destination(&u.fixture.settings, None);
    u.queue.wait_until_idle().await;
    assert_eq!(u.status(two), Status::Skipped);
    assert_eq!(u.fixture.server.object("two.bin").unwrap().data, "older");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_keeps_its_destination() {
    let mut u = uploads().await;
    u.fixture.settings.key_prefix = "a".to_owned();
    let denied = Fault::Error {
        status: 403,
        code: "AccessDenied".to_owned(),
    };
    let rule = Rule::new("CompleteMultipartUpload", denied).times(1);
    u.fixture.server.set_rules([rule]);
    u.fixture.server.put("b/big.bin", "something else");
    let id = u.add("big.bin", &pattern(11 * MIB));
    // The name was chosen on the page.
    u.queue
        .set_destination(&u.fixture.settings, Some("named.bin"));
    u.run().await;
    assert_eq!(u.status(id), Status::Failed);
    let sent = u.fixture.server.count("UploadPart");

    u.fixture.settings.key_prefix = "b".to_owned();
    u.fixture.settings.overwrite_behavior = OverwriteBehavior::Overwrite.stored();
    let new = u.add("new.txt", b"new");
    assert_eq!(u.queue.retry_failed(), 1);
    u.queue.set_destination(&u.fixture.settings, None);
    assert_eq!(u.item(id).key, "a/named.bin");
    assert_eq!(u.item(new).key, "b/new.txt");
    u.run().await;
    assert_eq!(u.status(id), Status::Completed, "{}", u.item(id).error);
    assert_eq!(u.fixture.server.count("UploadPart"), sent);
    assert_eq!(u.fixture.server.unfinished_uploads(), 0);
    let keys = u.fixture.server.keys();
    assert_eq!(keys, ["a/named.bin", "b/big.bin", "b/new.txt"]);
    let untouched = u.fixture.server.object("b/big.bin").unwrap();
    assert_eq!(untouched.data, "something else");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_never_goes_to_another_bucket() {
    let mut u = uploads().await;
    let id = u.add("one.txt", b"1");
    u.queue.cancel(id, false);
    let first = u.fixture.settings.clone();
    let mut profile = first.active_profile().clone();
    let bucket = profile.bucket_name.clone();
    profile.id = "another".to_owned();
    profile.bucket_name = "another-bucket".to_owned();
    let mut other = first.clone();
    other.active_bucket_profile_id = profile.id.clone();
    other.bucket_profiles.push(profile);
    u.queue.retry(&[id]);
    u.queue.set_destination(&other, None);
    let item = u.item(id);
    assert_eq!(item.profile, first.active_profile().id);
    assert_eq!(item.bucket, bucket);
    // The run has to be for the first bucket, unless something waits for the other one.
    let item_profile = item.profile;
    assert_eq!(u.queue.next_profile("another").unwrap(), item_profile);
    assert!(u.queue.has_waiting_retries());
    // The name of its own bucket was corrected in the settings.
    let mut corrected = other.clone();
    let own = &mut corrected.bucket_profiles[0];
    assert_eq!(own.id, item_profile);
    own.bucket_name = "corrected".to_owned();
    u.queue.set_destination(&corrected, None);
    assert_eq!(u.item(id).bucket, "corrected");
    assert_eq!(u.item(id).key, "one.txt");
    u.fixture.settings = other;
    u.add("two.txt", b"2");
    assert_eq!(u.queue.next_profile("another").unwrap(), "another");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_fails_the_file_and_ends_the_run() {
    let u = uploads().await;
    u.fixture.server.put("one.txt", "older");
    let one = u.add("one.txt", b"1");
    let two = u.add("two.txt", b"2");
    let ask: Ask = Arc::new(|_| panic!("expected by this test"));
    let connection = u.fixture.connect();
    assert!(u.queue.start(connection, &u.fixture.settings, ask));
    u.queue.wait_until_idle().await;
    assert_eq!(u.status(one), Status::Failed);
    assert!(u.item(one).error.contains("went wrong"));
    assert_eq!(u.status(two), Status::Queued);
    u.run().await;
    assert_eq!(u.status(two), Status::Completed);
}
