use std::{
    ffi::OsStr,
    path::{Component, Prefix},
};

use windows::Win32::Storage::FileSystem::GetDriveTypeW;

use super::*;

const QUOTE: u16 = b'"' as u16;
const PERCENT: u16 = b'%' as u16;
const DRIVE_REMOTE: u32 = 4;

impl App {
    /// Opens what was typed or pasted into the path field.
    pub fn open_typed_path(&self, index: usize, text: &OsStr) {
        let typed = unquote(text);
        if typed.is_empty() {
            self.show_pane_path(index);
            return;
        }
        let (base, in_archive) = {
            let listing = self.panes[index].listing.borrow();
            (listing.path.clone(), listing.archive.is_some())
        };
        let expanded = expand_variables(&typed, |name| std::env::var_os(name));
        // A real folder can have a name that looks like a variable.
        let path = if expanded != typed && exists_locally(&base.join(&typed)) {
            typed
        } else {
            expanded
        };
        let path = drive_root(path);
        let Ok(full) = std::path::absolute(base.join(&path)) else {
            self.navigate_path_field(index, Path::new(&path));
            return;
        };
        if (in_archive && full.starts_with(&base)) || !is_local(&full) || !full.is_file() {
            self.navigate_path_field(index, Path::new(&path));
            return;
        }
        if full
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
        {
            self.navigate_zip(index, full, Arc::from(""));
            return;
        }
        let (Some(folder), Some(name)) = (full.parent(), full.file_name()) else {
            return;
        };
        let name = name.encode_wide().collect::<Vec<_>>();
        let mut location = Location::new(folder.to_owned());
        location.anchors.focused = name.clone();
        location.anchors.selected = name.clone();
        location.anchors.top = name;
        self.go_archive_location(index, location);
    }
}

/// Resolves a typed folder, which may not exist yet. Returns `None` if nothing was typed.
pub(super) fn typed_folder(text: &OsStr, base: &Path) -> Option<PathBuf> {
    let typed = unquote(text);
    if typed.is_empty() {
        return None;
    }
    let expanded = expand_variables(&typed, |name| std::env::var_os(name));
    let path = if expanded != typed && exists_locally(&base.join(&typed)) {
        typed
    } else {
        expanded
    };
    std::path::absolute(base.join(drive_root(path))).ok()
}

/// Explorer's "Copy as path" puts quotes around the path.
fn unquote(text: &OsStr) -> OsString {
    let units = text.encode_wide().collect::<Vec<_>>();
    let blank = |unit: &u16| matches!(*unit, 9 | 32);
    let trim = |units: &[u16], skip: &dyn Fn(&u16) -> bool| {
        let start = units
            .iter()
            .position(|unit| !skip(unit))
            .unwrap_or(units.len());
        let end = units
            .iter()
            .rposition(|unit| !skip(unit))
            .map_or(start, |last| last + 1);
        units[start..end].to_vec()
    };
    let units = trim(&units, &blank);
    OsString::from_wide(&trim(&units, &|unit| *unit == QUOTE))
}

/// Replaces `%NAME%` with its value. Unknown names stay as typed, as in Windows.
fn expand_variables(text: &OsStr, lookup: impl Fn(&OsStr) -> Option<OsString>) -> OsString {
    let units = text.encode_wide().collect::<Vec<_>>();
    let mut output = Vec::with_capacity(units.len());
    let mut rest = units.as_slice();
    while let Some(start) = rest.iter().position(|&unit| unit == PERCENT) {
        output.extend_from_slice(&rest[..start]);
        rest = &rest[start..];
        let value = rest[1..]
            .iter()
            .position(|&unit| unit == PERCENT)
            .filter(|&length| length > 0)
            .and_then(|length| {
                let value = lookup(&OsString::from_wide(&rest[1..1 + length]))?;
                Some((value, length + 2))
            });
        if let Some((value, used)) = value {
            output.extend(value.encode_wide());
            rest = &rest[used..];
        } else {
            output.push(PERCENT);
            rest = &rest[1..];
        }
    }
    output.extend_from_slice(rest);
    OsString::from_wide(&output)
}

/// `C:` alone means the drive, not whatever folder Windows last used on it.
fn drive_root(mut path: OsString) -> OsString {
    let mut parts = Path::new(&path).components();
    if matches!(parts.next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
        && parts.next().is_none()
    {
        path.push("\\");
    }
    path
}

/// Looking at a file on an unavailable network drive could freeze the window.
pub(super) fn is_local(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let root = wide(format!("{}:\\", char::from(letter)));
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) != DRIVE_REMOTE }
}

fn exists_locally(path: &Path) -> bool {
    is_local(path) && path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_quotes_variables_and_bare_drives() {
        for (typed, expected) in [
            (r#""C:\My files\a.txt""#, r"C:\My files\a.txt"),
            (r#"  "C:\x"  "#, r"C:\x"),
            (r"C:\My files", r"C:\My files"),
            (r#""""#, ""),
            ("   ", ""),
        ] {
            assert_eq!(unquote(OsStr::new(typed)), expected);
        }
        let lookup = |name: &OsStr| {
            name.eq_ignore_ascii_case("appdata")
                .then(|| OsString::from(r"C:\Data"))
        };
        for (typed, expected) in [
            (r"%APPDATA%\x", r"C:\Data\x"),
            (r"%nope%\x", r"%nope%\x"),
            (r"C:\100% off\%AppData%", r"C:\100% off\C:\Data"),
            ("50%", "50%"),
            ("%%", "%%"),
        ] {
            assert_eq!(expand_variables(OsStr::new(typed), lookup), expected);
        }
        assert_eq!(drive_root("C:".into()), r"C:\");
        assert_eq!(drive_root(r"C:\x".into()), r"C:\x");
        assert_eq!(drive_root("x".into()), "x");
    }

    #[test]
    fn typed_paths_open_folders_reveal_files_and_enter_zips() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        let folder = std::path::absolute(root.path()).unwrap();
        let odd = folder.join("%TEMP%");
        std::fs::create_dir(&odd).unwrap();
        for name in ["notes.txt", "pack.zip"] {
            std::fs::write(folder.join(name), b"").unwrap();
        }
        let _apartment = shell::Apartment::enter()?;
        let window = create_window()?;
        let app = attach(window, &Workspace::default())?;
        let open = |path: &Path| {
            app.open_typed_path(0, OsStr::new(&format!("\"{}\"", path.display())));
            let listing = app.panes[0].listing.borrow();
            (listing.path.clone(), listing.archive.is_some())
        };
        assert_eq!(open(&folder), (folder.clone(), false));
        assert_eq!(open(&odd), (odd.clone(), false));
        assert_eq!(open(&folder.join("notes.txt")), (folder.clone(), false));
        let selected = app.panes[0]
            .navigation
            .borrow_mut()
            .current_mut()
            .location
            .anchors
            .selected
            .clone();
        assert_eq!(OsString::from_wide(&selected), "notes.txt");
        let zip = folder.join("pack.zip");
        assert_eq!(open(&zip), (zip, true));
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        assert_eq!(open(Path::new("%SystemRoot%")), (windows, false));
        unsafe { DestroyWindow(window)? };
        Ok(())
    }
}
