//! Unpacks whole ZIP, 7z, and RAR archives into a folder.

use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

use sevenz_rust2::{ArchiveReader, EntryDecision, Error as SevenZipError, Password};
use windows::{
    Win32::{
        Foundation::{ERROR_ACCESS_DENIED, FILETIME},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ, MOVE_FILE_FLAGS,
            MOVEFILE_REPLACE_EXISTING, MoveFileExW,
        },
    },
    core::PCWSTR,
};

use crate::{
    archive::{self, Stage, current},
    directory::{extended_path, grouped},
    find,
};

mod rar;

const PASSWORD: &str =
    "This archive is password-protected. Filehelm can't unpack protected archives yet.";
const DAMAGED: &str = "The archive is damaged or incomplete.";
const UNIX_LINK: u32 = 0o120000;
const UNIX_KIND: u32 = 0o170000;
const MAX_DECODER_THREADS: u32 = 4;

/// The file name patterns to unpack. No patterns means every file.
#[derive(Clone, Default)]
pub struct Mask(Vec<Vec<u16>>);

impl Mask {
    /// Patterns are separated by spaces or semicolons. Quotes keep spaces in a name.
    pub fn new(text: &OsStr) -> Self {
        let mut patterns = vec![Vec::new()];
        let mut quoted = false;
        for unit in text.encode_wide() {
            match u8::try_from(unit) {
                Ok(b'"') => quoted = !quoted,
                Ok(b' ' | b'\t' | b';') if !quoted => patterns.push(Vec::new()),
                _ => patterns.last_mut().unwrap().push(unit),
            }
        }
        patterns.retain(|pattern| !pattern.is_empty());
        let everything = |pattern: &Vec<u16>| {
            let text = String::from_utf16_lossy(pattern);
            text == "*" || text == "*.*"
        };
        if patterns.iter().any(everything) {
            patterns.clear();
        }
        Self(patterns)
    }

    fn all(&self) -> bool {
        self.0.is_empty()
    }

    fn matches(&self, name: &str) -> bool {
        let name = name.encode_utf16().collect::<Vec<_>>();
        self.all() || self.0.iter().any(|pattern| find::glob(pattern, &name))
    }
}

#[derive(Clone)]
pub struct Options {
    pub mask: Mask,
    /// Keep the folders stored in the archive.
    pub paths: bool,
    pub overwrite: bool,
    /// Put each archive in its own folder.
    pub separate: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mask: Mask::default(),
            paths: true,
            overwrite: false,
            separate: false,
        }
    }
}

/// Goes by the name alone, so it can run for every selected row.
pub fn is_archive(name: &OsStr) -> bool {
    Path::new(name).extension().is_some_and(|extension| {
        ["zip", "7z", "rar"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// Splits `name.part02.rar` into `name` and `02`.
fn volume(name: &str) -> Option<(&str, &str)> {
    let stem = name
        .len()
        .checked_sub(4)
        .filter(|&end| name.is_char_boundary(end) && name[end..].eq_ignore_ascii_case(".rar"))
        .map(|end| &name[..end])?;
    let (base, part) = stem.rsplit_once('.')?;
    let digits = part
        .get(..4)
        .filter(|label| label.eq_ignore_ascii_case("part"))
        .map(|_| &part[4..])?;
    (!base.is_empty() && !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some((base, digits))
}

/// A split RAR always unpacks from its first part, whichever part was selected.
pub fn first_volume(name: OsString) -> OsString {
    let Some(text) = name.to_str() else {
        return name;
    };
    let Some((base, digits)) = volume(text) else {
        return name;
    };
    let start = base.len() + ".part".len();
    let end = start + digits.len();
    format!(
        "{}{:0width$}{}",
        &text[..start],
        1,
        &text[end..],
        width = digits.len()
    )
    .into()
}

/// The folder name for an archive unpacked into its own folder.
pub fn folder_name(name: &OsStr) -> OsString {
    let stem = name
        .to_str()
        .and_then(volume)
        .map(|(base, _)| OsStr::new(base))
        .or_else(|| Path::new(name).file_stem())
        .unwrap_or(name);
    let mut units = stem.encode_wide().collect::<Vec<_>>();
    while matches!(units.last(), Some(&(0x20 | 0x2e))) {
        units.pop();
    }
    OsString::from_wide(&units)
}

enum Format {
    Zip,
    SevenZip,
    Rar,
}

impl Format {
    /// Goes by content first, since archives are sometimes given the wrong extension.
    fn detect(path: &Path, file: &File) -> io::Result<Self> {
        let mut start = Vec::new();
        file.take(8).read_to_end(&mut start)?;
        let named = |known: &str| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case(known))
        };
        Ok(if start.starts_with(b"7z\xbc\xaf\x27\x1c") {
            Self::SevenZip
        } else if start.starts_with(b"Rar!\x1a\x07") {
            Self::Rar
        } else if start.starts_with(b"PK") {
            Self::Zip
        } else if named("7z") {
            Self::SevenZip
        } else if named("rar") {
            Self::Rar
        } else {
            Self::Zip
        })
    }
}

/// Keeps other programs from changing the archive while it is being read.
fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
}

#[derive(Default)]
pub struct Summary {
    pub files: usize,
    folders: usize,
    existing: usize,
    duplicates: usize,
    left_out: usize,
    first_left_out: Option<String>,
    failed: usize,
    first_failure: Option<String>,
}

impl Summary {
    pub fn failed(&self) -> bool {
        self.failed > 0
    }

    pub fn nothing_added(&self) -> bool {
        self.files == 0 && self.folders == 0
    }

    fn leave_out(&mut self, name: &str) {
        self.left_out += 1;
        self.first_left_out.get_or_insert_with(|| name.to_owned());
    }

    fn fail(&mut self, files: usize, name: &OsStr, reason: impl std::fmt::Display) {
        self.failed += files;
        self.first_failure
            .get_or_insert_with(|| format!("{}: {reason}", name.to_string_lossy()));
    }

    /// Everything the user should know about besides the unpacked files.
    pub fn detail(&self) -> Option<String> {
        let count = |count: usize, one: &str, many: &str| {
            format!(
                "{} {}",
                grouped(count as u64),
                if count == 1 { one } else { many }
            )
        };
        let mut parts = Vec::new();
        if self.failed > 0 {
            parts.push(format!(
                "{} ({})",
                count(
                    self.failed,
                    "file could not be saved",
                    "files could not be saved"
                ),
                self.first_failure.as_deref().unwrap_or_default()
            ));
        }
        if self.existing > 0 {
            parts.push(count(
                self.existing,
                "existing file kept",
                "existing files kept",
            ));
        }
        if self.duplicates > 0 {
            parts.push(count(
                self.duplicates,
                "file skipped because another file has the same name",
                "files skipped because other files have the same names",
            ));
        }
        if self.left_out > 0 {
            parts.push(format!(
                "{} ({})",
                count(
                    self.left_out,
                    "link or unsafe name left out",
                    "links or unsafe names left out"
                ),
                self.first_left_out.as_deref().unwrap_or_default()
            ));
        }
        if parts.is_empty() && self.nothing_added() {
            parts.push("No files to unpack.".into());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

struct Writing {
    file: File,
    path: PathBuf,
    size: Option<u64>,
    written: u64,
    modified: FILETIME,
}

/// Collects unpacked files in a hidden folder, then moves them into place.
/// No links are ever created there, so archive names cannot lead outside it.
struct Output<'a> {
    stage: Stage,
    _root: File,
    payload: PathBuf,
    target: PathBuf,
    subfolder: Option<&'a str>,
    options: &'a Options,
    zone: Option<Vec<u8>>,
    created: HashSet<PathBuf>,
    dates: Vec<(PathBuf, FILETIME)>,
    writing: Option<Writing>,
    summary: Summary,
    check: &'a dyn Fn() -> bool,
    progress: &'a mut dyn FnMut(u64),
}

impl<'a> Output<'a> {
    fn check(&self) -> io::Result<()> {
        current(&self.check)
    }

    /// Returns where a member goes, relative to the destination.
    fn place(&self, name: &str) -> Option<String> {
        let name = name.replace('\\', "/");
        let name = name.strip_suffix('/').unwrap_or(&name);
        let name = name.strip_prefix("./").unwrap_or(name);
        if !archive::valid_member_path(name) {
            return None;
        }
        let name = if self.options.paths {
            name
        } else {
            file_name(name)
        };
        Some(match self.subfolder {
            Some(folder) => format!("{folder}/{name}"),
            None => name.to_owned(),
        })
    }

    /// Returns false if a file already has the name of one of the folders.
    fn create_folders(&mut self, folders: &str) -> io::Result<bool> {
        let mut path = self.payload.clone();
        for part in folders.split('/').filter(|part| !part.is_empty()) {
            path.push(part);
            if self.created.contains(&path) {
                continue;
            }
            match fs::create_dir(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if !fs::symlink_metadata(&path)?.is_dir() {
                        return Ok(false);
                    }
                }
                Err(error) => return Err(error),
            }
            self.created.insert(path.clone());
        }
        Ok(true)
    }

    fn folder(&mut self, name: &str, modified: FILETIME) -> io::Result<()> {
        self.check()?;
        if !self.options.paths || !self.options.mask.all() {
            return Ok(());
        }
        let Some(place) = self.place(name) else {
            self.summary.leave_out(name);
            return Ok(());
        };
        if self.create_folders(&place)? {
            self.dates.push((join(&self.payload, &place), modified));
        } else {
            self.summary.duplicates += 1;
        }
        Ok(())
    }

    /// Returns false if the file's data should be skipped.
    fn start(&mut self, name: &str, size: Option<u64>, modified: FILETIME) -> io::Result<bool> {
        self.check()?;
        if !self.wants(name) {
            return Ok(false);
        }
        let wanted = self.create(name, size, modified)?;
        if !wanted {
            (self.progress)(size.unwrap_or(0));
        }
        Ok(wanted)
    }

    fn wants(&self, name: &str) -> bool {
        self.options.mask.matches(file_name(name))
    }

    fn create(&mut self, name: &str, size: Option<u64>, modified: FILETIME) -> io::Result<bool> {
        let Some(place) = self.place(name) else {
            self.summary.leave_out(name);
            return Ok(false);
        };
        if !self.options.overwrite && fs::symlink_metadata(join(&self.target, &place)).is_ok() {
            self.summary.existing += 1;
            return Ok(false);
        }
        let parent = place.rsplit_once('/').map_or("", |(parent, _)| parent);
        if !self.create_folders(parent)? {
            self.summary.duplicates += 1;
            return Ok(false);
        }
        let path = join(&self.payload, &place);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => {
                self.writing = Some(Writing {
                    file,
                    path,
                    size,
                    written: 0,
                    modified,
                });
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                self.summary.duplicates += 1;
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.check()?;
        let Some(writing) = &mut self.writing else {
            return Ok(());
        };
        writing.written += bytes.len() as u64;
        if writing.size.is_some_and(|size| writing.written > size) {
            return Err(io::Error::other(DAMAGED));
        }
        writing.file.write_all(bytes)?;
        (self.progress)(bytes.len() as u64);
        Ok(())
    }

    fn finish(&mut self) -> io::Result<PathBuf> {
        let writing = self.writing.take().expect("a started file");
        if writing.size.is_some_and(|size| writing.written != size) {
            return Err(io::Error::other(DAMAGED));
        }
        if let Some(zone) = &self.zone {
            fs::write(archive::zone_path(&writing.path), zone).map_err(|error| {
                io::Error::other(format!(
                    "Could not mark the file as downloaded from the internet. {error}"
                ))
            })?;
        }
        // Writing the mark also updates the date, so restore it last.
        archive::set_modified(&writing.file, writing.modified);
        self.summary.files += 1;
        Ok(writing.path)
    }

    fn copy(&mut self, reader: &mut dyn Read, buffer: &mut [u8]) -> io::Result<()> {
        loop {
            self.check()?;
            let count = reader.read(buffer)?;
            if count == 0 {
                return Ok(());
            }
            self.write(&buffer[..count])?;
        }
    }

    fn publish(mut self) -> io::Result<Summary> {
        self.check()?;
        if let Some(folder) = self.subfolder {
            self.create_folders(folder)?;
        }
        // Writing children updates folder dates, so restore those last.
        for (path, modified) in &self.dates {
            archive::set_directory_modified(path, *modified);
        }
        self.summary.folders = self.dates.len();
        merge(
            &self.payload,
            &self.target,
            self.options.overwrite,
            &mut self.summary,
        )?;
        drop(self.stage);
        Ok(self.summary)
    }
}

fn file_name(name: &str) -> &str {
    let name = name.trim_end_matches(['/', '\\']);
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// The destination can be a `\\?\` path, which needs Windows separators.
fn join(root: &Path, place: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(place.split('/').filter(|part| !part.is_empty()));
    path
}

fn move_item(from: &Path, to: &Path, flags: MOVE_FILE_FLAGS) -> windows::core::Result<()> {
    let from = extended_path(from);
    let to = extended_path(to);
    unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), flags) }
}

fn count_files(folder: &Path) -> usize {
    fs::read_dir(folder).map_or(0, |entries| {
        entries
            .flatten()
            .map(|entry| {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    count_files(&entry.path())
                } else {
                    1
                }
            })
            .sum()
    })
}

/// Moves new items into place and merges folders that already exist.
/// A problem with one file does not hold back the others.
fn merge(from: &Path, to: &Path, overwrite: bool, summary: &mut Summary) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let folder = entry.file_type()?.is_dir();
        let Err(error) = move_item(&source, &target, MOVE_FILE_FLAGS(0)) else {
            continue;
        };
        let skip = |summary: &mut Summary, reason: Option<&dyn std::fmt::Display>| {
            let files = if folder { count_files(&source) } else { 1 };
            summary.files -= files;
            if let Some(reason) = reason {
                summary.fail(files.max(1), &entry.file_name(), reason);
            } else {
                summary.existing += files;
            }
        };
        match fs::symlink_metadata(&target) {
            Ok(existing) => {
                let link = existing.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
                if link || existing.is_dir() != folder {
                    skip(
                        summary,
                        Some(&"a link, file, or folder with this name is in the way"),
                    );
                } else if folder {
                    merge(&source, &target, overwrite, summary)?;
                } else if !overwrite {
                    skip(summary, None);
                } else if let Err(error) = move_item(&source, &target, MOVEFILE_REPLACE_EXISTING) {
                    skip(summary, Some(&error.message()));
                }
            }
            // Antivirus can briefly hold a new file, which blocks moving its folder.
            Err(_) if folder && error.code() == ERROR_ACCESS_DENIED.to_hresult() => {
                if let Err(error) = fs::create_dir(&target) {
                    skip(summary, Some(&error));
                } else {
                    merge(&source, &target, overwrite, summary)?;
                }
            }
            Err(_) => skip(summary, Some(&error.message())),
        }
    }
    Ok(())
}

/// The bytes that will be unpacked, for the progress bar. Zero if that can't be told.
pub fn total(path: &Path, options: &Options, check: &dyn Fn() -> bool) -> u64 {
    let size = || -> io::Result<u64> {
        let file = open(path)?;
        let mut total = 0_u64;
        let mut add = |name: &str, size: u64| {
            if options.mask.matches(file_name(name)) {
                total = total.saturating_add(size);
            }
        };
        match Format::detect(path, &file)? {
            Format::Zip => {
                let (archive, _) = archive::open(path, &check)?;
                for index in 0..archive.len() {
                    current(&check)?;
                    let entry = archive.by_index_data(index).map_err(io::Error::other)?;
                    if let Some((name, false)) = archive::member_path(&entry) {
                        add(&name, entry.size());
                    }
                }
            }
            Format::SevenZip => {
                for entry in &seven_zip(path)?.archive().files {
                    if entry.has_stream() && !entry.is_directory() {
                        add(entry.name(), entry.size());
                    }
                }
            }
            Format::Rar => rar::sizes(path, check, &mut add)?,
        }
        Ok(total)
    };
    size().unwrap_or(0)
}

/// `subfolder` is the folder inside `destination` that receives the files, if any.
/// Nothing is added to the destination unless the whole archive could be read.
pub fn unpack(
    path: &Path,
    destination: &Path,
    subfolder: Option<&OsStr>,
    options: &Options,
    check: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
) -> io::Result<Summary> {
    current(&check)?;
    let subfolder = subfolder
        .map(|name| {
            name.to_str()
                .filter(|name| !name.contains('/') && archive::valid_member_path(name))
                .ok_or_else(|| {
                    io::Error::other("The archive's name can't be used as a folder name.")
                })
        })
        .transpose()?;
    // Holding the archive open also keeps its own contents from replacing it.
    let file = open(path)?;
    let format = Format::detect(path, &file)?;
    fs::create_dir_all(destination)?;
    let target = fs::canonicalize(destination)?;
    let root = archive::lock_directory(&target)?;
    let zone = if archive::named_streams(&root) {
        archive::read_zone(path)?
    } else {
        None
    };
    let stage = Stage::create(&target)?;
    let payload = stage.path.join("payload");
    fs::create_dir(&payload)?;
    let mut output = Output {
        stage,
        _root: root,
        payload,
        target,
        subfolder,
        options,
        zone,
        created: HashSet::new(),
        dates: Vec::new(),
        writing: None,
        summary: Summary::default(),
        check,
        progress,
    };
    match format {
        Format::Zip => unpack_zip(path, &mut output)?,
        Format::SevenZip => unpack_seven_zip(path, &mut output)?,
        Format::Rar => rar::unpack(path, &mut output)?,
    }
    output.publish()
}

fn unpack_zip(path: &Path, output: &mut Output) -> io::Result<()> {
    let (mut archive, _) = archive::open(path, &output.check)?;
    let mut buffer = vec![0; 256 * 1024];
    for index in 0..archive.len() {
        let (name, directory, size, modified, encrypted) = {
            let entry = archive.by_index_data(index).map_err(io::Error::other)?;
            let Some((name, directory)) = archive::member_path(&entry) else {
                let name = entry.name().unwrap_or_else(|_| "?".into());
                if output.wants(&name) {
                    output.summary.leave_out(&name);
                }
                continue;
            };
            (
                name.into_owned(),
                directory,
                entry.size(),
                archive::modified(&entry),
                entry.encrypted(),
            )
        };
        if directory {
            output.folder(&name, modified)?;
        } else if output.start(&name, Some(size), modified)? {
            if encrypted {
                return Err(io::Error::other(PASSWORD));
            }
            let mut reader = archive.by_index(index).map_err(io::Error::other)?;
            output.copy(&mut reader, &mut buffer)?;
            output.finish()?;
        }
    }
    Ok(())
}

fn seven_zip(path: &Path) -> io::Result<ArchiveReader<BufReader<File>>> {
    let file = BufReader::with_capacity(64 * 1024, open(path)?);
    let mut reader = ArchiveReader::new(file, Password::empty()).map_err(seven_zip_error)?;
    let threads = std::thread::available_parallelism().map_or(1, |count| count.get() as u32);
    reader.set_thread_count(threads.min(MAX_DECODER_THREADS));
    Ok(reader)
}

fn seven_zip_error(error: SevenZipError) -> io::Error {
    match error {
        SevenZipError::PasswordRequired | SevenZipError::MaybeBadPassword(_) => {
            io::Error::other(PASSWORD)
        }
        SevenZipError::BadSignature(_) => io::Error::other("This is not a 7z archive."),
        SevenZipError::ChecksumVerificationFailed | SevenZipError::NextHeaderCrcMismatch => {
            io::Error::other(DAMAGED)
        }
        SevenZipError::UnsupportedCompressionMethod(method) => io::Error::other(format!(
            "The archive uses a compression method that isn't supported ({method})."
        )),
        SevenZipError::Io(error, _) => damaged_end(error),
        error => io::Error::other(format!("{DAMAGED} {error}")),
    }
}

fn damaged_end(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        io::Error::other(DAMAGED)
    } else {
        error
    }
}

fn unpack_seven_zip(path: &Path, output: &mut Output) -> io::Result<()> {
    let mut reader = seven_zip(path)?;
    let archive = reader.archive();
    if (0..archive.files.len()).any(|index| archive.is_file_encrypted(index)) {
        return Err(io::Error::other(PASSWORD));
    }
    let mut buffer = vec![0; 256 * 1024];
    let mut failure = None;
    let result = reader.for_each_entries_with_decision(|entry, data| {
        let mut member = || -> io::Result<()> {
            let name = entry.name();
            let attributes = if entry.has_windows_attributes {
                entry.windows_attributes()
            } else {
                0
            };
            let link = attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
                || (attributes >> 16) & UNIX_KIND == UNIX_LINK;
            let modified = if entry.has_last_modified_date {
                filetime(u64::from(entry.last_modified_date()))
            } else {
                FILETIME::default()
            };
            if entry.is_anti_item() {
                // These only say what to delete when updating a backup.
            } else if link {
                if output.wants(name) {
                    output.summary.leave_out(name);
                }
            } else if entry.is_directory() {
                output.folder(name, modified)?;
            } else if output.start(name, Some(entry.size()), modified)? {
                output.copy(data, &mut buffer)?;
                output.finish()?;
                return Ok(());
            }
            // Later files in a solid archive depend on the data of skipped ones.
            output.copy(data, &mut buffer)
        };
        Ok(match member() {
            Ok(()) => EntryDecision::Continue,
            Err(error) => {
                failure = Some(error);
                EntryDecision::Stop
            }
        })
    });
    if let Some(error) = failure {
        return Err(damaged_end(error));
    }
    result.map_err(seven_zip_error)
}

fn filetime(ticks: u64) -> FILETIME {
    FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    }
}

#[cfg(test)]
mod tests;
