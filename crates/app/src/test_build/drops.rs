//! Files that a second process drags onto the window with OLE, as File Explorer does.

use std::{
    io::Read,
    process::{Command, Stdio},
};

use slint::winit_030::{WinitWindowAccessor, winit::window::WindowLevel};

use super::*;
use crate::Upload;

const DRAGS: usize = 300;
/// For all drags together.
const LIMIT: Duration = Duration::from_secs(150);
const DRAG: &str = "--drag-files";

/// The second process: `--drag-files <folder> <x> <y>`. Prints one line for each drag.
pub fn drag_files() -> bool {
    let arguments: Vec<String> = std::env::args().skip_while(|text| text != DRAG).collect();
    let [_, folder, x, y] = &arguments[..] else {
        return false;
    };
    let (x, y) = (x.parse().unwrap(), y.parse().unwrap());
    let mut files: Vec<PathBuf> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    for index in 0..DRAGS {
        // One file, or a few with a folder.
        let first = index % files.len();
        let some = if index % 3 == 0 {
            &files[..]
        } else {
            &files[first..=first]
        };
        match uploader_platform::drag_source::drag(some, x, y) {
            Ok(true) => println!("taken"),
            Ok(false) => println!("refused"),
            Err(error) => println!("failed: {error}"),
        }
    }
    true
}

impl SelfTest {
    pub async fn real_drops(&self) {
        let many = self.app.paths.root().join("sample files").join("many");
        for index in 0..200 {
            self.file(&format!("many/file {index}.txt"), 10);
        }
        self.app.add_paths(vec![many]);
        self.until("200 files are in the queue", || self.rows().len() == 200)
            .await;
        for name in ["a.txt", "zażółć.txt", "报告.pdf", "folder/inside.bin"] {
            self.file(&format!("dragged/{name}"), 100);
        }
        let folder = self.app.paths.root().join("sample files").join("dragged");

        let window = self.window();
        let (x, y) = window
            .window()
            .with_winit_window(|window| {
                window.set_window_level(WindowLevel::AlwaysOnTop);
                window.focus_window();
                let (corner, size) = (window.inner_position().unwrap(), window.inner_size());
                (
                    corner.x + size.width as i32 / 3,
                    corner.y + size.height as i32 / 2,
                )
            })
            .unwrap();
        pause(300).await;
        let start = Instant::now();
        let output = self
            .app
            .run_blocking(move || {
                let mut source = Command::new(std::env::current_exe().unwrap())
                    .arg(DRAG)
                    .arg(folder)
                    .args([x.to_string(), y.to_string()])
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut output = source.stdout.take().unwrap();
                let reader = std::thread::spawn(move || {
                    let mut text = String::new();
                    let _ = output.read_to_string(&mut text);
                    text
                });
                while source.try_wait().unwrap().is_none() {
                    if start.elapsed() > LIMIT {
                        let _ = source.kill();
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                reader.join().unwrap()
            })
            .await;
        self.say(&format!("The source ran for {:?}", start.elapsed()));
        let count = |text: &str| output.lines().filter(|line| line.starts_with(text)).count();
        let failed: Vec<_> = output
            .lines()
            .filter(|line| line.starts_with("failed"))
            .collect();
        self.say(&format!(
            "Drags: {} taken, {} refused, {} failed {:?}",
            count("taken"),
            count("refused"),
            failed.len(),
            failed.first(),
        ));
        let log = || -> String {
            let folder = fs::read_dir(self.app.paths.log_dir()).unwrap();
            let files = folder.map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap());
            files.collect()
        };
        let mut unusual: Vec<String> = log()
            .lines()
            .filter_map(|line| {
                Some(
                    line.split_once("Unusual answers of a source: ")?
                        .1
                        .to_owned(),
                )
            })
            .collect();
        self.say(&format!("Drags with unusual answers: {}", unusual.len()));
        unusual.sort();
        unusual.dedup();
        unusual
            .iter()
            .take(20)
            .for_each(|text| self.say(&format!("  {text}")));

        let drops = || log().matches("items were dropped.").count();
        // Every window of a PC refuses a drag now and then, for a second or two.
        let taken = count("taken");
        self.until("the app has heard of every drop", || drops() == taken)
            .await;
        assert!(taken >= DRAGS * 95 / 100, "only {taken} of {DRAGS}");
        self.until("the dragged files were added once", || {
            self.rows().len() == 204
        })
        .await;
        assert!(!window.global::<Upload>().get_dragging());
        window.window().with_winit_window(|window| {
            window.set_window_level(WindowLevel::Normal);
        });
        self.clear_queue().await;
    }

    pub async fn clear_queue(&self) {
        let window = self.window();
        let page = window.global::<Upload>();
        for row in self.rows() {
            page.invoke_remove(row.id);
        }
        self.until("the list is empty", || page.get_count() == 0)
            .await;
    }
}
