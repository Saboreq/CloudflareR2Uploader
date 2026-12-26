//! Example objects for trying the app by hand.

use std::collections::BTreeMap;

use crate::{FakeR2, store::Object};

pub fn fill(server: &FakeR2) {
    let put = |key: &str, kind: &str, data: Vec<u8>| {
        let headers = BTreeMap::from([
            ("content-type".to_owned(), kind.to_owned()),
            ("cache-control".to_owned(), "max-age=3600".to_owned()),
            ("x-amz-meta-source".to_owned(), "fake-r2".to_owned()),
        ]);
        server.put_object(key, Object::new(data.into(), headers));
    };
    put(
        "readme.md",
        "text/markdown",
        b"# Example\n\nA *fake* bucket.\n".to_vec(),
    );
    put(
        "data/config.json",
        "application/json",
        br#"{"name":"example","list":[1,2,3]}"#.to_vec(),
    );
    put(
        "data/table.csv",
        "text/csv",
        b"name,size\none,1\ntwo,2\n".to_vec(),
    );
    put(
        "data/feed.xml",
        "application/xml",
        b"<feed><entry>one</entry></feed>".to_vec(),
    );
    put(
        "site/index.html",
        "text/html",
        b"<script>alert('must never run')</script>".to_vec(),
    );
    put("photos/red.bmp", "image/bmp", bitmap(320, 200));
    for name in [
        "zażółć-gęślą-jaźń.txt",
        "отчёт-2026.txt",
        "报告-最终版.txt",
        "レポート.txt",
        "تقرير.txt",
    ] {
        put(
            &format!("names/{name}"),
            "text/plain; charset=utf-8",
            name.as_bytes().to_vec(),
        );
    }
    put(
        "builds/app-1.7.5-win-x64.zip",
        "application/zip",
        vec![7; 12 * 1024 * 1024],
    );
    put("empty-folder/", "application/x-directory", Vec::new());
    for index in 0..600 {
        put(
            &format!("many/file-{index:04}.log"),
            "text/plain",
            format!("line {index}\n").into_bytes(),
        );
    }
}

/// An uncompressed picture with a red gradient.
fn bitmap(width: u32, height: u32) -> Vec<u8> {
    let row = (width * 3).next_multiple_of(4);
    let size = 54 + row * height;
    let mut data = b"BM".to_vec();
    for value in [
        size,
        0,
        54,
        40,
        width,
        height,
        1 | 24 << 16,
        0,
        row * height,
        2835,
        2835,
        0,
        0,
    ] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    for y in 0..height {
        for x in 0..width {
            data.extend_from_slice(&[(y * 255 / height) as u8, 40, (x * 255 / width) as u8]);
        }
        data.resize(54 + ((y + 1) * row) as usize, 0);
    }
    data
}
