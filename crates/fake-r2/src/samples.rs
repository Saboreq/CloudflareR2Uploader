//! Example objects for trying the app by hand.

use std::{collections::BTreeMap, sync::LazyLock};

use bytes::Bytes;
use chrono::{DateTime, TimeDelta, Utc};

use crate::{FakeR2, store::Object};

/// The contents of all large objects, so that they need memory only once.
static LARGE: LazyLock<Bytes> = LazyLock::new(|| vec![7; 15 << 20].into());

pub fn fill(server: &FakeR2) {
    fill_release(server);
    let put = |key: &str, kind: &str, data: Bytes| {
        let headers = BTreeMap::from([
            ("content-type".to_owned(), kind.to_owned()),
            ("cache-control".to_owned(), "max-age=3600".to_owned()),
            ("x-amz-meta-source".to_owned(), "fake-r2".to_owned()),
        ]);
        server.put_object(key, Object::new(data, headers));
    };
    put(
        "readme.md",
        "text/markdown",
        b"# Example\n\nA *fake* bucket.\n".to_vec().into(),
    );
    put(
        "data/config.json",
        "application/json",
        br#"{"name":"example","list":[1,2,3]}"#.to_vec().into(),
    );
    put(
        "data/table.csv",
        "text/csv",
        b"name,size\none,1\ntwo,2\n".to_vec().into(),
    );
    put(
        "data/feed.xml",
        "application/xml",
        b"<feed><entry>one</entry></feed>".to_vec().into(),
    );
    put(
        "site/index.html",
        "text/html",
        b"<script>alert('must never run')</script>".to_vec().into(),
    );
    put("photos/red.bmp", "image/bmp", bitmap(320, 200).into());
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
            name.as_bytes().to_vec().into(),
        );
    }
    put(
        "builds/app-1.7.5-win-x64.zip",
        "application/zip",
        LARGE.slice(..12 << 20),
    );
    put("empty-folder/", "application/x-directory", Bytes::new());
    for index in 0..600 {
        put(
            &format!("many/file-{index:04}.log"),
            "text/plain",
            format!("line {index}\n").into_bytes().into(),
        );
    }
}

/// A folder that looks like one of a real bucket.
fn fill_release(server: &FakeR2) {
    let start: DateTime<Utc> = DateTime::from_timestamp(1_785_789_600, 0).unwrap_or_default();
    let mut minutes = 0;
    let mut put = |name: &str, kind: &str, data: Bytes| {
        let headers = BTreeMap::from([
            ("content-type".to_owned(), kind.to_owned()),
            (
                "cache-control".to_owned(),
                "public, max-age=86400".to_owned(),
            ),
            ("x-amz-meta-release".to_owned(), "1.7.5".to_owned()),
            ("x-amz-meta-channel".to_owned(), "stable".to_owned()),
        ]);
        let mut object = Object::new(data, headers);
        minutes += 97;
        object.modified = start - TimeDelta::minutes(minutes);
        server.put_object(&format!("releases/1.7.5/{name}"), object);
    };
    let binary = "application/octet-stream";
    let megabytes = |number: usize| LARGE.slice(..number * 1024 * 1024 + 300_000);
    for name in ["linux", "macos", "symbols", "windows"] {
        put(
            &format!("{name}/setup.bin"),
            binary,
            vec![1; 900_000].into(),
        );
        put(
            &format!("{name}/notes.txt"),
            "text/plain",
            b"Notes\n".to_vec().into(),
        );
    }
    put("app-1.7.5-linux-x86_64.AppImage", binary, megabytes(13));
    put("app-1.7.5-macos-arm64.dmg", binary, megabytes(12));
    put("app-1.7.5-win-x64.zip", "application/zip", megabytes(14));
    put("app-1.7.5-win-x64.zip.sig", binary, vec![9; 566].into());
    put(
        "checksums.sha256",
        "text/plain",
        "0d9c1a7be2  app-1.7.5-win-x64.zip\n".repeat(30).into(),
    );
    put("installer-banner.png", "image/png", png(1600, 500).into());
    put("launcher-icon.png", "image/png", png(512, 512).into());
    put(
        "manifest.json",
        "application/json",
        br#"{"version":"1.7.5","channel":"stable","files":[{"name":"app-1.7.5-win-x64.zip","size":148,"signed":true},{"name":"app-1.7.5-macos-arm64.dmg","size":121,"signed":true}],"notes":"release-notes.md"}"#.to_vec().into(),
    );
    put("preview-clip.mp4", "video/mp4", megabytes(4));
    put(
        "release-notes.md",
        "text/markdown",
        b"# 1.7.5\n\n- Uploads continue after a restart\n- The file list is faster\n- Fixes a crash when a folder is removed during an upload\n\n## Known problems\n\nNone.\n".to_vec().into(),
    );
    put("user-guide.pdf", "application/pdf", pdf(3).into());
    put(
        "damaged.png",
        "image/png",
        b"this is not a picture".to_vec().into(),
    );
    put(
        "a very long file name that somebody typed to describe everything in it, final version 12.7.391.tar.gz",
        "application/gzip",
        LARGE.slice(..2_700_000),
    );
    for name in [
        "przewodnik-użytkownika.txt",
        "руководство-пользователя.txt",
        "用户指南-最终版本.txt",
        "دليل المستخدم.txt",
    ] {
        put(
            name,
            "text/plain; charset=utf-8",
            name.as_bytes().to_vec().into(),
        );
    }
}

/// A violet square with round corners in front of a dark background.
fn png(width: u32, height: u32) -> Vec<u8> {
    let (side, radius) = (height * 7 / 10, height as i64 / 7);
    let (left, top) = ((width - side) / 2, (height - side) / 2);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    // How far a coordinate is into a rounded corner.
    let corner = |position: u32, start: u32| {
        let position = i64::from(position) - i64::from(start);
        let last = i64::from(side) - radius;
        (radius - position).max(position - last).max(0)
    };
    for y in 0..height {
        for x in 0..width {
            let (dx, dy) = (corner(x, left), corner(y, top));
            let is_inside = dx * dx + dy * dy <= radius * radius;
            let shade = (y * 60 / height) as u8;
            pixels.extend_from_slice(&if is_inside {
                [150 - shade, 98 - shade, 250 - shade / 2, 255]
            } else {
                [24 + shade / 4, 24 + shade / 4, 38 + shade / 3, 255]
            });
        }
    }
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let writer = encoder.write_header();
    writer
        .and_then(|mut writer| writer.write_image_data(&pixels))
        .expect("writing to memory works");
    file
}

/// Pages with a heading and some lines of text.
fn pdf(pages: usize) -> Vec<u8> {
    let kids: Vec<String> = (0..pages)
        .map(|page| format!("{} 0 R", 4 + page * 2))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {pages} >>",
            kids.join(" ")
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for page in 0..pages {
        let line = "(Everything on this page is only an example for the preview.) Tj 0 -22 Td ";
        let text = format!(
            "BT /F1 30 Tf 60 740 Td (User guide, page {}) Tj /F1 13 Tf 0 -50 Td {} ET",
            page + 1,
            line.repeat(24)
        );
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + page * 2
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{text}\nendstream",
            text.len()
        ));
    }
    let mut file = "%PDF-1.4\n".to_owned();
    let mut offsets = String::new();
    for (index, object) in objects.iter().enumerate() {
        offsets += &format!("{:010} 00000 n \n", file.len());
        file += &format!("{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let (start, size) = (file.len(), objects.len() + 1);
    file += &format!(
        "xref\n0 {size}\n0000000000 65535 f \n{offsets}trailer\n\
         << /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    );
    file.into_bytes()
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
