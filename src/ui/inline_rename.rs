//! Renames a file directly in its row after a second, slower click on its name.

use super::*;

struct Edit {
    pane: usize,
    row: usize,
    source: PathBuf,
}

#[derive(Default)]
pub(super) struct InlineRename {
    edit: RefCell<Option<Edit>>,
    /// What was typed, until the list has closed its edit box.
    entered: RefCell<Option<(Edit, OsString)>>,
    /// The pane and location of the latest click.
    clicked: Cell<Option<(usize, usize)>>,
    /// Listing updates that would move the row being edited.
    deferred: RefCell<Vec<Update>>,
}

impl App {
    pub fn list_clicked(&self, list: HWND) {
        if let Some(index) = self.panes.iter().position(|pane| pane.list == list) {
            let location = self.panes[index].listing.borrow().location;
            self.inline_rename.clicked.set(Some((index, location)));
        }
    }

    /// Returns false to keep the list from opening its edit box.
    pub fn begin_inline_rename(&self, index: usize, row: usize) -> bool {
        let pane = &self.panes[index];
        // The list waits before it asks, so something else may have started since the click.
        let location = {
            let listing = pane.listing.borrow();
            if !listing.disk_ready() {
                return false;
            }
            listing.location
        };
        if self.operation_active.get()
            || self.right_drag.get().is_some()
            || self.inline_rename.clicked.get() != Some((index, location))
            || pane.count() != 1
            || !self.list_has_input(pane.list)
        {
            return false;
        }
        let Some((source, directory)) = pane.item(row as isize) else {
            return false;
        };
        let Some(original) = source.file_name() else {
            return false;
        };
        let edit = HWND(send(pane.list, LVM_GETEDITCONTROL, 0, 0) as _);
        send(edit, EM_SETLIMITTEXT, 255, 0);
        let end = stem_length(&source, directory);
        let text = wide(original);
        unsafe {
            let _ = SetWindowTextW(edit, PCWSTR(text.as_ptr()));
            // The list selects the whole name after this returns.
            let _ = PostMessageW(Some(edit), EM_SETSEL, WPARAM(0), LPARAM(end as isize));
        }
        self.inline_rename.edit.replace(Some(Edit {
            pane: index,
            row,
            source,
        }));
        true
    }

    /// `name` is `None` if the edit was canceled.
    pub fn end_inline_rename(&self, name: Option<OsString>) {
        let Some(edit) = self.inline_rename.edit.take() else {
            return;
        };
        if let Some(name) = name
            && edit.source.file_name() != Some(name.as_os_str())
        {
            self.inline_rename.entered.replace(Some((edit, name)));
            unsafe {
                let _ = PostMessageW(Some(self.window), RENAME_ENTERED, WPARAM(0), LPARAM(0));
            }
        }
        // Applies the updates that were held back.
        wake(self.window.0 as usize);
    }

    pub fn finish_inline_rename(&self) {
        let Some((edit, name)) = self.inline_rename.entered.take() else {
            return;
        };
        if let Some(error) = prompt::invalid_name(&name) {
            message(self.window, "Invalid name", error, MB_OK | MB_ICONWARNING);
            self.resume_inline_rename(&edit, &name);
        } else if !self.operation_active.get() {
            self.submit_rename(edit.source, name);
        }
    }

    /// Opens the edit box again so a rejected name can be corrected.
    fn resume_inline_rename(&self, edit: &Edit, name: &OsStr) {
        let pane = &self.panes[edit.pane];
        if pane
            .item(edit.row as isize)
            .is_none_or(|(path, _)| path != edit.source)
        {
            return;
        }
        self.focus_list(edit.pane);
        // The name may have been entered by clicking somewhere else.
        self.list_clicked(pane.list);
        let none = LIST_VIEW_ITEM_STATE_FLAGS(0);
        item_state(pane.list, usize::MAX, none, LVIS_SELECTED);
        let current = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
        item_state(pane.list, edit.row, current, current);
        let control = HWND(send(pane.list, LVM_EDITLABELW, edit.row, 0) as _);
        if !control.0.is_null() {
            let text = wide(name);
            unsafe {
                let _ = SetWindowTextW(control, PCWSTR(text.as_ptr()));
                let _ = PostMessageW(Some(control), EM_SETSEL, WPARAM(0), LPARAM(-1));
            }
        }
    }

    /// Whether a key belongs to the edit box rather than to a shortcut.
    pub fn inline_rename_key(&self, msg: &MSG) -> bool {
        let pane = match &*self.inline_rename.edit.borrow() {
            Some(edit) => edit.pane,
            None => return false,
        };
        if !unsafe { IsChild(self.panes[pane].list, msg.hwnd) }.as_bool() {
            return false;
        }
        if msg.message == WM_KEYDOWN && VIRTUAL_KEY(msg.wParam.0 as u16) == VK_TAB {
            // Losing focus accepts the name.
            self.focus_list(1 - pane);
        } else {
            unsafe {
                let _ = TranslateMessage(msg);
                DispatchMessageW(msg);
            }
        }
        true
    }

    /// Holds back an update for the pane being edited. Returns it if it can be applied now.
    pub fn defer_while_renaming(&self, update: Update) -> Option<Update> {
        let (Update::Archive { pane, .. }
        | Update::Directory { pane, .. }
        | Update::View { pane, .. }) = &update;
        if self
            .inline_rename
            .edit
            .borrow()
            .as_ref()
            .is_some_and(|edit| edit.pane == *pane)
        {
            self.inline_rename.deferred.borrow_mut().push(update);
            return None;
        }
        Some(update)
    }

    pub fn take_deferred_updates(&self) -> Vec<Update> {
        if self.inline_rename.edit.borrow().is_some() {
            return Vec::new();
        }
        self.inline_rename.deferred.take()
    }

    fn list_has_input(&self, list: HWND) -> bool {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            let focus = GetFocus();
            (focus == list || IsChild(list, focus).as_bool())
                && IsWindowEnabled(self.window).as_bool()
                && GetGUIThreadInfo(GetCurrentThreadId(), &mut info).is_ok()
                && (info.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE)).0 == 0
        }
    }
}

/// The length of the part to select, which leaves out a file's extension.
pub(super) fn stem_length(source: &Path, directory: bool) -> usize {
    let name = if directory {
        source.file_name()
    } else {
        source.file_stem()
    };
    name.map_or(0, |name| name.encode_wide().count())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn pump(app: &App, done: impl Fn() -> bool, limit: Duration) -> bool {
        let start = Instant::now();
        loop {
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if !app.inline_rename_key(&msg) {
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            if done() {
                return true;
            }
            if focus_lost() {
                return false;
            }
            if start.elapsed() > limit {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    struct CloseOnDrop(HWND);

    impl Drop for CloseOnDrop {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }

    fn focus_lost() -> bool {
        unsafe { GetFocus() }.0.is_null()
    }

    /// Fails the test, unless another window took the focus, which ends any edit.
    macro_rules! ensure {
        ($condition:expr) => {
            if !$condition {
                assert!(focus_lost(), "{}", stringify!($condition));
                return Ok(false);
            }
        };
    }

    #[test]
    fn clicking_a_selected_name_again_renames_it_in_place() -> Result<()> {
        // Other tests and programs open windows too, so an interrupted attempt starts over.
        for _ in 0..15 {
            if rename_in_place()? {
                return Ok(());
            }
        }
        panic!("other windows kept taking the focus");
    }

    /// Returns false if another window took the focus.
    fn rename_in_place() -> Result<bool> {
        const WAIT: Duration = Duration::from_secs(20);
        let root = tempfile::tempdir().unwrap();
        let folder = std::path::absolute(root.path()).unwrap();
        for name in ["one.tar.txt", "two.txt"] {
            std::fs::write(folder.join(name), b"").unwrap();
        }
        let _apartment = shell::Apartment::enter()?;
        let window = create_window()?;
        let app = attach(window, &Workspace::default())?;
        let _closed = CloseOnDrop(window);
        unsafe {
            let _ = ShowWindow(window, SW_SHOW);
        }
        let pane = &app.panes[0];
        app.navigate(0, folder.clone());
        app.focus_list(0);
        let listed = |name: &str| {
            let listing = pane.listing.borrow();
            listing.disk_ready() && listing.rows.iter().any(|row| row.filename() == name)
        };
        ensure!(pump(&app, || listed("one.tar.txt"), WAIT));
        let row_of = |name: &str| {
            let listing = pane.listing.borrow();
            listing.rows.iter().position(|row| row.filename() == name)
        };
        let row = row_of("one.tar.txt").unwrap();
        let click = || {
            let mut rect = RECT {
                left: LVIR_LABEL as i32,
                ..Default::default()
            };
            send(pane.list, LVM_GETITEMRECT, row, &raw mut rect as isize);
            let at = LPARAM(((rect.left + 8) | (((rect.top + rect.bottom) / 2) << 16)) as isize);
            unsafe {
                PostMessageW(Some(pane.list), WM_LBUTTONDOWN, WPARAM(1), at).unwrap();
                PostMessageW(Some(pane.list), WM_LBUTTONUP, WPARAM(0), at).unwrap();
            }
        };
        let editing = || app.inline_rename.edit.borrow().is_some();
        let slow = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }) + 300);
        let control = || HWND(send(pane.list, LVM_GETEDITCONTROL, 0, 0) as _);
        let press = |key: VIRTUAL_KEY| unsafe {
            PostMessageW(
                Some(control()),
                WM_KEYDOWN,
                WPARAM(key.0 as usize),
                LPARAM(1),
            )
            .unwrap();
        };
        let enter = |name: &str| unsafe {
            let text = wide(name);
            let _ = SetWindowTextW(control(), PCWSTR(text.as_ptr()));
        };

        // The first click only selects.
        click();
        ensure!(!pump(&app, editing, slow));
        ensure!(pane.count() == 1);

        // A second click edits the name, with the extension left unselected.
        click();
        ensure!(pump(&app, editing, WAIT));
        ensure!(!pump(&app, || false, Duration::from_millis(50)));
        ensure!(window_text(control()) == "one.tar.txt");
        let selection = send(control(), EM_GETSEL, 0, 0);
        ensure!((selection & 0xffff, selection >> 16) == (0, 7));

        // A folder change doesn't disturb typing. Escape keeps the old name.
        enter("half typed");
        std::fs::write(folder.join("new.txt"), b"").unwrap();
        app.refresh(0);
        let held = || !app.inline_rename.deferred.borrow().is_empty();
        ensure!(pump(&app, held, WAIT));
        ensure!(window_text(control()) == "half typed");
        press(VK_ESCAPE);
        ensure!(pump(&app, || listed("new.txt"), WAIT));
        ensure!(!editing() && folder.join("one.tar.txt").exists());

        // Enter renames the file and keeps it selected.
        let row = row_of("one.tar.txt").unwrap();
        send(pane.list, LVM_EDITLABELW, row, 0);
        ensure!(editing());
        enter("zebra.txt");
        press(VK_RETURN);
        // The folder can list the new name before the operation reports back.
        let renamed = || listed("zebra.txt") && !app.operation_active.get();
        ensure!(pump(&app, renamed, WAIT));
        ensure!(folder.join("zebra.txt").exists() && !folder.join("one.tar.txt").exists());
        ensure!(pane.selected_paths().1 == [folder.join("zebra.txt")]);

        // A rejected name can be corrected, even after clicking in the other pane.
        let rejected = Edit {
            pane: 0,
            row: row_of("zebra.txt").unwrap(),
            source: folder.join("zebra.txt"),
        };
        app.list_clicked(app.panes[1].list);
        app.focus_list(1);
        item_state(
            pane.list,
            usize::MAX,
            LIST_VIEW_ITEM_STATE_FLAGS(0),
            LVIS_SELECTED,
        );
        app.resume_inline_rename(&rejected, OsStr::new("bad?.txt"));
        ensure!(editing());
        ensure!(window_text(control()) == "bad?.txt");
        press(VK_ESCAPE);
        ensure!(pump(&app, || !editing(), WAIT));

        // A click made in another folder doesn't start an edit here.
        app.inline_rename.clicked.set(Some((0, usize::MAX)));
        send(pane.list, LVM_EDITLABELW, 0, 0);
        ensure!(!editing());
        Ok(true)
    }
}
