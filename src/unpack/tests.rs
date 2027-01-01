use std::{cell::Cell, collections::BTreeMap};

use sevenz_rust2::{ArchiveEntry, ArchiveWriter, NtTime};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;

const DATE: u64 = 132_251_763_060_000_000; // 2020-02-03 04:05:06 UTC

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(r"src\unpack\fixtures")
        .join(name)
}

fn run(path: &Path, destination: &Path, options: &Options) -> io::Result<Summary> {
    let folder = options
        .separate
        .then(|| folder_name(path.file_name().unwrap()));
    unpack(
        path,
        destination,
        folder.as_deref(),
        options,
        &|| true,
        &mut |_| {},
    )
}

fn message(path: &Path, destination: &Path) -> String {
    run(path, destination, &Options::default())
        .err()
        .expect("an error")
        .to_string()
}

/// Lists every file with its size, and every folder.
fn tree(root: &Path) -> BTreeMap<String, Option<u64>> {
    fn walk(root: &Path, folder: &Path, found: &mut BTreeMap<String, Option<u64>>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().to_str().unwrap();
            let name = name.replace('\\', "/");
            if path.is_dir() {
                found.insert(name, None);
                walk(root, &path, found);
            } else {
                found.insert(name, Some(path.metadata().unwrap().len()));
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(root, root, &mut found);
    found
}

fn names(root: &Path) -> Vec<String> {
    tree(root).into_keys().collect()
}

fn seven_zip_file(path: &Path, members: &[(&str, Option<&[u8]>)]) {
    let mut writer = ArchiveWriter::create(path).unwrap();
    for (name, data) in members {
        let mut entry = if data.is_some() {
            ArchiveEntry::new_file(name)
        } else {
            ArchiveEntry::new_directory(name)
        };
        entry.has_last_modified_date = true;
        entry.last_modified_date = NtTime::from(DATE);
        writer.push_archive_entry(entry, *data).unwrap();
    }
    writer.finish().unwrap();
}

fn zip_file(path: &Path, members: &[(&str, &[u8])]) {
    let mut writer = ZipWriter::new(File::create(path).unwrap());
    for (name, data) in members {
        writer
            .start_file(*name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap();
}

#[test]
fn names_and_masks() {
    for (name, expected) in [
        ("a.ZIP", true),
        ("a.7z", true),
        ("a.part2.Rar", true),
        ("a.tar", false),
        ("zip", false),
    ] {
        assert_eq!(is_archive(OsStr::new(name)), expected, "{name}");
    }
    for (name, first, folder) in [
        ("film.part03.rar", "film.part01.rar", "film"),
        ("film.PART2.rar", "film.PART1.rar", "film"),
        ("film.party.rar", "film.party.rar", "film.party"),
        ("notes .zip", "notes .zip", "notes"),
        ("v1.2.7z", "v1.2.7z", "v1.2"),
        ("æøå.part1.rar", "æøå.part1.rar", "æøå"),
    ] {
        assert_eq!(first_volume(name.into()), first);
        assert_eq!(folder_name(OsStr::new(name)), folder);
    }
    let matches = |mask: &str, name: &str| Mask::new(OsStr::new(mask)).matches(name);
    for mask in ["", "*.*", "*", "*.txt *.*"] {
        assert!(matches(mask, "README"), "{mask}");
    }
    assert!(matches("*.TXT;*.md", "a.md") && matches("*.TXT *.md", "a.txt"));
    assert!(!matches("*.txt", "a.txt.exe") && !matches("note", "notes"));
    assert!(matches("\"my file.txt\"", "My File.txt"));
}

#[test]
fn unpacks_solid_rar_with_references_dates_and_unicode() {
    let root = tempfile::tempdir().unwrap();
    let path = fixture("solid.rar");
    let options = Options::default();
    assert_eq!(total(&path, &options, &|| true), 5 + 15 + 3 + 3000 + 3000);
    let summary = run(&path, root.path(), &options).unwrap();
    assert_eq!((summary.files, summary.detail()), (5, None));
    let expected = [
        ("docs", None),
        ("docs/blåbær 日本.txt", Some(15)),
        ("docs/empty", None),
        ("docs/one.bin", Some(3000)),
        ("docs/readme.txt", Some(5)),
        ("docs/two.bin", Some(3000)),
        ("top.txt", Some(3)),
    ];
    assert_eq!(
        tree(root.path()),
        expected.map(|(name, size)| (name.to_owned(), size)).into()
    );
    let docs = root.path().join("docs");
    assert_eq!(fs::read(docs.join("two.bin")).unwrap(), [b'a'; 3000]);
    let written = |name: &str| docs.join(name).metadata().unwrap().last_write_time();
    assert_eq!(written("readme.txt"), DATE);
    assert_eq!(written("empty"), 131_908_718_450_000_000);

    // A reference still needs its original when only the reference is new.
    fs::remove_file(docs.join("one.bin")).unwrap();
    let some = Options {
        mask: Mask::new(OsStr::new("*.txt one.bin")),
        ..Options::default()
    };
    let summary = run(&path, root.path(), &some).unwrap();
    assert_eq!(summary.files, 1);
    assert_eq!(summary.detail().unwrap(), "3 existing files kept");
}

#[test]
fn joins_split_rar_and_names_missing_parts() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("new/out");
    let summary = run(&fixture("split.part1.rar"), &out, &Options::default()).unwrap();
    assert_eq!(summary.files, 2);
    assert_eq!(tree(&out)["noise.bin"], Some(5000));

    let empty = root.path().join("empty");
    fs::create_dir(&empty).unwrap();
    assert!(message(&fixture("split.part2.rar"), &empty).contains("first part"));
    for name in ["split.part1.rar", "split.part2.rar"] {
        fs::copy(fixture(name), root.path().join(name)).unwrap();
    }
    let error = message(&root.path().join("split.part1.rar"), &empty);
    assert!(error.contains("split.part3.rar"), "{error}");
    for name in ["password.rar", "hidden-names.rar"] {
        assert_eq!(message(&fixture(name), &empty), PASSWORD, "{name}");
    }
    let mut bytes = fs::read(fixture("split.part1.rar")).unwrap();
    bytes[1000] ^= 1;
    let damaged = root.path().join("split.part1.rar");
    fs::write(&damaged, bytes).unwrap();
    fs::copy(
        fixture("split.part3.rar"),
        root.path().join("split.part3.rar"),
    )
    .unwrap();
    assert_eq!(message(&damaged, &empty), DAMAGED);
    assert!(names(&empty).is_empty(), "nothing may be left behind");
}

#[test]
fn unpacks_7z_safely() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("a.7z");
    seven_zip_file(
        &path,
        &[
            ("docs/a.txt", Some(b"first")),
            ("docs\\b.txt", Some(b"second")),
            ("../evil.txt", Some(b"no")),
            ("C:/evil.txt", Some(b"no")),
            ("docs/a.txt:stream", Some(b"no")),
            ("DOCS/A.TXT", Some(b"twice")),
            ("empty", None),
        ],
    );
    let out = root.path().join("out");
    let summary = run(&path, &out, &Options::default()).unwrap();
    assert_eq!(summary.files, 2);
    assert_eq!(
        summary.detail().unwrap(),
        "1 file skipped because another file has the same name · \
         3 links or unsafe names left out (../evil.txt)"
    );
    assert_eq!(names(&out), ["docs", "docs/a.txt", "docs/b.txt", "empty"]);
    let file = out.join("docs/a.txt");
    assert_eq!(fs::read(&file).unwrap(), b"first");
    assert_eq!(file.metadata().unwrap().last_write_time(), DATE);

    let mut bytes = fs::read(&path).unwrap();
    bytes[34] ^= 0x55;
    fs::write(&path, &bytes).unwrap();
    let empty = root.path().join("empty");
    run(&path, &empty, &Options::default())
        .err()
        .expect("damage");
    fs::write(&path, &bytes[..bytes.len() - 20]).unwrap();
    run(&path, &empty, &Options::default())
        .err()
        .expect("damage");
    assert!(names(&empty).is_empty());
}

#[test]
fn applies_the_dialog_options_and_merges_folders() {
    let root = tempfile::tempdir().unwrap();
    // The wrong extension must not matter.
    let path = root.path().join("bundle.rar");
    zip_file(
        &path,
        &[
            ("docs/a.txt", b"new a"),
            ("docs/deep/b.txt", b"new b"),
            ("c.log", b"new c"),
        ],
    );
    let out = root.path().join("out");
    fs::create_dir_all(out.join("docs")).unwrap();
    fs::write(out.join("docs/a.txt"), b"old").unwrap();
    fs::write(out.join("docs/mine.txt"), b"mine").unwrap();
    let defaults = Options::default();
    let summary = run(&path, &out, &defaults).unwrap();
    assert_eq!(summary.files, 2);
    assert_eq!(summary.detail().unwrap(), "1 existing file kept");
    assert_eq!(fs::read(out.join("docs/a.txt")).unwrap(), b"old");

    let overwrite = Options {
        overwrite: true,
        ..defaults.clone()
    };
    let summary = run(&path, &out, &overwrite).unwrap();
    assert_eq!((summary.files, summary.detail()), (3, None));
    assert_eq!(fs::read(out.join("docs/a.txt")).unwrap(), b"new a");
    assert_eq!(fs::read(out.join("docs/mine.txt")).unwrap(), b"mine");

    // A file in use is reported while the others are still replaced.
    let held = open(&out.join("docs/a.txt")).unwrap();
    let summary = run(&path, &out, &overwrite).unwrap();
    assert!(summary.failed() && summary.files == 2);
    assert!(summary.detail().unwrap().contains("a.txt"));
    drop(held);

    let flat = Options {
        mask: Mask::new(OsStr::new("*.txt")),
        paths: false,
        separate: true,
        ..defaults
    };
    run(&path, &out, &flat).unwrap();
    assert_eq!(names(&out.join("bundle")), ["a.txt", "b.txt"]);
    assert_eq!(total(&path, &flat, &|| true), 10);
}

#[test]
fn canceling_leaves_nothing_and_downloads_stay_marked() {
    let root = tempfile::tempdir().unwrap();
    let rar = root.path().join("solid.rar");
    fs::copy(fixture("solid.rar"), &rar).unwrap();
    let out = root.path().join("out");
    let calls = Cell::new(0);
    let check = || {
        calls.set(calls.get() + 1);
        calls.get() < 12
    };
    let error = unpack(&rar, &out, None, &Options::default(), &check, &mut |_| {})
        .err()
        .expect("a canceled job");
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(names(&out).is_empty());

    let mark = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    fs::write(archive::zone_path(&rar), mark).unwrap();
    run(&rar, &out, &Options::default()).unwrap();
    for name in ["top.txt", "docs/two.bin"] {
        let path = out.join(name);
        assert_eq!(fs::read(archive::zone_path(&path)).unwrap(), mark);
    }
}
