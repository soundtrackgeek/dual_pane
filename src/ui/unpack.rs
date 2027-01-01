use windows::Win32::{
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
    UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    },
};

use super::*;
use crate::unpack::{Mask, Options, first_volume, is_archive};

const DESTINATION: u16 = 171;
const FILES: u16 = 172;
const PATHS: u16 = 173;
const OVERWRITE: u16 = 174;
const SEPARATE: u16 = 175;
const BROWSE: u16 = 176;
// Static control styles missing from the bindings.
const SS_NOPREFIX: u32 = 0x80;
const SS_ENDELLIPSIS: u32 = 0x4000;

struct Dialog<'a> {
    label: String,
    font: HFONT,
    folder: &'a Path,
    destination: &'a Path,
    result: RefCell<Option<(PathBuf, Options)>>,
}

pub(super) fn is_archive_row(entry: &Entry) -> bool {
    !entry.directory && is_archive(&entry.filename())
}

impl App {
    /// Returns the selected archives and their folder. Inside a ZIP, that is the ZIP itself.
    pub fn selected_archives(&self) -> (PathBuf, Vec<OsString>) {
        let pane = &self.panes[self.active.get()];
        let listing = pane.listing.borrow();
        if listing.archive.is_some() {
            return match (listing.path.parent(), listing.path.file_name()) {
                (Some(folder), Some(name)) if listing.ready() => {
                    (folder.to_owned(), vec![name.to_owned()])
                }
                _ => Default::default(),
            };
        }
        if !listing.disk_ready() {
            return Default::default();
        }
        let mut seen = HashSet::new();
        let names = pane
            .selection()
            .filter_map(|row| listing.rows.get(row))
            .filter(|entry| is_archive_row(entry))
            .map(|entry| first_volume(entry.filename()))
            .filter(|name| seen.insert(name.to_string_lossy().to_lowercase()))
            .collect();
        (listing.path.clone(), names)
    }

    pub fn unpack_selection(&self) {
        if !self.can_queue_transfer() {
            return;
        }
        let index = self.active.get();
        let (folder, archives) = self.selected_archives();
        let label = match archives.as_slice() {
            [] => {
                *self.operation_status.borrow_mut() =
                    "Select a ZIP, 7z, or RAR archive to unpack.".into();
                self.status_changed();
                return;
            }
            [name] => format!("Unpack {} to:", name.to_string_lossy()),
            names => format!("Unpack {} archives to:", grouped(names.len() as u64)),
        };
        let destination = {
            let target = self.panes[1 - index].listing.borrow();
            if target.disk_ready() {
                target.path.clone()
            } else {
                folder.clone()
            }
        };
        let state = Dialog {
            label,
            font: self.font.get(),
            folder: &folder,
            destination: &destination,
            result: RefCell::new(None),
        };
        if let Err(error) = prompt::show_dialog(
            self.window,
            [290, 134],
            Some(dialog_proc),
            LPARAM((&state as *const Dialog) as isize),
        ) {
            message(
                self.window,
                "Could not open the unpack dialog",
                &error.message(),
                MB_OK | MB_ICONERROR,
            );
        }
        let result = state.result.into_inner();
        self.focus_list(index);
        if let Some((destination, options)) = result {
            self.queue_unpack(folder, destination, archives, options);
        }
    }

    /// Unpacks next to the selected archives without asking anything.
    pub fn extract_here(&self, separate: bool) {
        let (folder, archives) = self.selected_archives();
        if !archives.is_empty() {
            let options = Options {
                separate,
                ..Options::default()
            };
            self.queue_unpack(folder.clone(), folder, archives, options);
        }
    }

    fn queue_unpack(
        &self,
        folder: PathBuf,
        destination: PathBuf,
        archives: Vec<OsString>,
        options: Options,
    ) {
        self.enqueue_transfer(crate::transfer::Request::unpack(
            [folder, destination],
            archives,
            options,
        ));
        self.show_transfers_auto();
    }
}

fn initialize(dialog: HWND, state: &Dialog) -> Result<()> {
    unsafe {
        SetWindowTextW(dialog, w!("Unpack files"))?;
    }
    let label = wide(&state.label);
    let destination = wide(with_separator(state.destination));
    let plain = WINDOW_EX_STYLE::default();
    let text = WINDOW_STYLE(SS_NOPREFIX | SS_ENDELLIPSIS);
    let edit = WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
    let check = WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32);
    let controls: [prompt::Control; 10] = [
        (
            w!("Static"),
            PCWSTR(label.as_ptr()),
            plain,
            text,
            170,
            [9, 8, 281, 19],
        ),
        (
            w!("Edit"),
            PCWSTR(destination.as_ptr()),
            WS_EX_CLIENTEDGE,
            edit,
            DESTINATION,
            [9, 20, 281, 35],
        ),
        (
            w!("Static"),
            w!("&Files to unpack:"),
            plain,
            WINDOW_STYLE(0),
            169,
            [9, 44, 75, 54],
        ),
        (
            w!("Edit"),
            w!("*.*"),
            WS_EX_CLIENTEDGE,
            edit,
            FILES,
            [78, 41, 281, 56],
        ),
        (
            w!("Button"),
            w!("Unpack &path names if stored with files"),
            plain,
            check,
            PATHS,
            [9, 62, 281, 74],
        ),
        (
            w!("Button"),
            w!("O&verwrite existing files"),
            plain,
            check,
            OVERWRITE,
            [9, 76, 281, 88],
        ),
        (
            w!("Button"),
            w!("Unpack each archive to a &separate subfolder (name of the archive)"),
            plain,
            check,
            SEPARATE,
            [9, 90, 281, 102],
        ),
        (
            w!("Button"),
            w!("OK"),
            plain,
            WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            IDOK.0 as u16,
            [113, 110, 165, 126],
        ),
        (
            w!("Button"),
            w!("&Browse…"),
            plain,
            WS_TABSTOP,
            BROWSE,
            [171, 110, 223, 126],
        ),
        (
            w!("Button"),
            w!("Cancel"),
            plain,
            WS_TABSTOP,
            IDCANCEL.0 as u16,
            [229, 110, 281, 126],
        ),
    ];
    for control in controls {
        let window = prompt::add_control(dialog, state.font, control)?;
        match control.4 {
            DESTINATION => {
                send(window, EM_SETLIMITTEXT, 32_767, 0);
                send(window, EM_SETSEL, 0, -1);
                unsafe {
                    let _ = SetFocus(Some(window));
                }
            }
            PATHS => {
                send(window, BM_SETCHECK, BST_CHECKED.0 as usize, 0);
            }
            _ => {}
        }
    }
    send(dialog, DM_SETDEFID, IDOK.0 as usize, 0);
    Ok(())
}

fn with_separator(folder: &Path) -> OsString {
    let mut text = folder.as_os_str().to_owned();
    if text.encode_wide().last() != Some(u16::from(b'\\')) {
        text.push("\\");
    }
    text
}

fn field(dialog: HWND, id: u16) -> HWND {
    unsafe { GetDlgItem(Some(dialog), i32::from(id)) }.unwrap_or_default()
}

fn checked(dialog: HWND, id: u16) -> bool {
    send(field(dialog, id), BM_GETCHECK, 0, 0) == BST_CHECKED.0 as isize
}

fn accept(dialog: HWND, state: &Dialog) -> bool {
    let typed = window_text(field(dialog, DESTINATION));
    let Some(destination) = path_field::typed_folder(&typed, state.folder) else {
        message(
            dialog,
            "Unpack files",
            "Enter the folder to unpack to.",
            MB_OK | MB_ICONWARNING,
        );
        unsafe {
            let _ = SetFocus(Some(field(dialog, DESTINATION)));
        }
        return false;
    };
    let options = Options {
        mask: Mask::new(&window_text(field(dialog, FILES))),
        paths: checked(dialog, PATHS),
        overwrite: checked(dialog, OVERWRITE),
        separate: checked(dialog, SEPARATE),
    };
    state.result.replace(Some((destination, options)));
    true
}

fn browse(dialog: HWND, state: &Dialog) -> Result<()> {
    let typed = window_text(field(dialog, DESTINATION));
    unsafe {
        let picker: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        picker.SetOptions(picker.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
        if let Some(folder) = path_field::typed_folder(&typed, state.folder)
            && path_field::is_local(&folder)
            && let Ok(item) = shell::item(&folder)
        {
            let _ = picker.SetFolder(&item);
        }
        // An error here means the user closed the picker.
        if picker.Show(Some(dialog)).is_err() {
            return Ok(());
        }
        let name = picker.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.as_ptr().cast()));
        let text = wide(with_separator(&path));
        SetWindowTextW(field(dialog, DESTINATION), PCWSTR(text.as_ptr()))
    }
}

unsafe extern "system" fn dialog_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    unsafe {
        match msg {
            WM_INITDIALOG => {
                let state = &*(lparam.0 as *const Dialog);
                SetWindowLongPtrW(window, GWLP_USERDATA, lparam.0);
                if initialize(window, state).is_err() {
                    let _ = EndDialog(window, -1);
                }
                // Focus has already been placed in the destination.
                return 0;
            }
            WM_COMMAND if wparam.0 as u16 == IDOK.0 as u16 => {
                let state = &*(GetWindowLongPtrW(window, GWLP_USERDATA) as *const Dialog);
                if accept(window, state) {
                    let _ = EndDialog(window, IDOK.0 as isize);
                }
                return 1;
            }
            WM_COMMAND if wparam.0 as u16 == BROWSE => {
                let state = &*(GetWindowLongPtrW(window, GWLP_USERDATA) as *const Dialog);
                if let Err(error) = browse(window, state) {
                    message(
                        window,
                        "Could not choose a folder",
                        &error.message(),
                        MB_OK | MB_ICONWARNING,
                    );
                }
                return 1;
            }
            WM_CLOSE | WM_COMMAND if msg == WM_CLOSE || wparam.0 as u16 == IDCANCEL.0 as u16 => {
                let _ = EndDialog(window, IDCANCEL.0 as isize);
                return 1;
            }
            _ => {}
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// Runs the window's messages until the condition holds.
    fn pump(done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(30), "timed out");
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Changes the dialog's fields from another thread, as a user would, and accepts it.
    fn answer(destination: &str) -> thread::JoinHandle<()> {
        let destination = destination.to_owned();
        let process = std::process::id();
        thread::spawn(move || {
            let started = Instant::now();
            loop {
                assert!(started.elapsed() < Duration::from_secs(30), "no dialog");
                thread::sleep(Duration::from_millis(20));
                let Ok(dialog) = (unsafe { FindWindowW(None, w!("Unpack files")) }) else {
                    continue;
                };
                let mut owner = 0;
                unsafe { GetWindowThreadProcessId(dialog, Some(&mut owner)) };
                if owner != process || field(dialog, IDCANCEL.0 as u16).is_invalid() {
                    continue;
                }
                let initial = window_text(field(dialog, DESTINATION));
                assert!(initial.to_string_lossy().ends_with('\\'));
                assert!(checked(dialog, PATHS));
                assert!(!checked(dialog, OVERWRITE) && !checked(dialog, SEPARATE));
                send(field(dialog, SEPARATE), BM_CLICK, 0, 0);
                let text = wide(&destination);
                send(
                    field(dialog, DESTINATION),
                    WM_SETTEXT,
                    0,
                    text.as_ptr() as isize,
                );
                send(dialog, WM_COMMAND, IDOK.0 as usize, 0);
                return;
            }
        })
    }

    #[test]
    fn unpacks_the_selected_archives_from_the_dialog_and_menu() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        let folder = std::path::absolute(root.path()).unwrap();
        for name in ["one.zip", "two.zip"] {
            let file = std::fs::File::create(folder.join(name)).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("docs/a.txt", options).unwrap();
            writer.finish().unwrap();
        }
        std::fs::write(folder.join("notes.txt"), b"").unwrap();
        let _apartment = shell::Apartment::enter()?;
        let window = create_window()?;
        let app = attach(window, &Workspace::default())?;
        let pane = &app.panes[0];
        app.navigate(0, folder.clone());
        app.active.set(0);
        pump(|| pane.listing.borrow().disk_ready() && pane.listing.borrow().rows.len() == 3);

        app.unpack_selection();
        assert!(app.operation_status.borrow().starts_with("Select a ZIP"));
        item_state(pane.list, usize::MAX, LVIS_SELECTED, LVIS_SELECTED);
        assert_eq!(app.selected_archives().1, ["one.zip", "two.zip"]);

        let user = answer("sub\\new");
        assert!(app.alt_key(VK_F9));
        user.join().unwrap();
        let idle = || !app.operation_active.get() && app.waiting_transfers() == 0;
        pump(idle);
        for name in ["one", "two"] {
            assert!(
                folder
                    .join("sub\\new")
                    .join(name)
                    .join("docs/a.txt")
                    .is_file()
            );
        }

        app.command(EXTRACT_HERE);
        pump(idle);
        assert!(folder.join("docs/a.txt").is_file());
        unsafe { DestroyWindow(window)? };
        Ok(())
    }
}
