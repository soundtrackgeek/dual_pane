use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString, c_void},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

use windows::{
    Win32::{
        Foundation::*,
        Globalization::{CSTR_EQUAL, CompareStringOrdinal},
        Graphics::{Dwm::*, Gdi::*},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            LibraryLoader::GetModuleHandleW,
            Registry::*,
            Threading::GetCurrentThreadId,
        },
        UI::{
            Accessibility::{
                CLSID_AccPropServices, IAccPropServices, Name_Property_GUID, PROPID_ACC_NAME,
            },
            Controls::*,
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, PWSTR, Result, w},
};

use crate::{
    directory::{
        Column, Entry, InitialScan, Rows, Scanner, Sort, Update, format_column_size, format_size,
        grouped, wide,
    },
    folder_size::{FolderSize, SizeResult, Sizer},
    shell::{self, Icons, Operation, Transfer},
    watch::{Notice, Rename, Watcher},
};

mod archives;
mod batch_rename;
mod bookmarks;
mod comparison;
mod context_menu;
mod drives;
mod file_interop;
mod file_menu;
mod find_files;
mod inline_rename;
mod navigation;
mod paint;
mod pairs;
mod path_field;
mod placement;
mod prompt;
mod quick_view;
mod shell_menu;
mod transfers;
mod undo_history;
mod unpack;
mod workspace;

use navigation::{Anchors, Bookmark, Location, SavedPair, Tabs};
use workspace::Workspace;

const WAKE: u32 = WM_APP + 1;
const FIND_WAKE: u32 = WM_APP + 2;
const RENAME_ENTERED: u32 = WM_APP + 3;
const COPY: u16 = 101;
const MOVE: u16 = 102;
const REFRESH: u16 = 103;
const VIEW: u16 = 104;
const RENAME: u16 = 105;
const CREATE_FOLDER: u16 = 106;
const RECYCLE: u16 = 107;
const COMPARE: u16 = 108;
const TRANSFERS: u16 = 109;
// The sort commands follow the order of `Column`.
const SORT_NAME: u16 = 236;
const SORT_EXTENSION: u16 = 237;
const SORT_SIZE: u16 = 238;
const SORT_MODIFIED: u16 = 239;
const SYSTEM: u16 = 110;
const LIGHT: u16 = 111;
const DARK: u16 = 112;
const FIND_FILES: u16 = 113;
const QUICK_VIEW: u16 = 117;
const BATCH_RENAME: u16 = 118;
const CLIP_CUT: u16 = 119;
const CLIP_COPY: u16 = 120;
const CLIP_PASTE: u16 = 127;
const OP_HISTORY: u16 = 128;
const SHOW_HIDDEN: u16 = 129;
const PACK_ZIP: u16 = 130;
const UNPACK: u16 = 137;
const EXTRACT_HERE: u16 = 138;
const EXTRACT_TO_FOLDER: u16 = 139;
const CALC_FOLDER_SIZES: u16 = 135;
const CALC_SELECTED_FOLDER_SIZES: u16 = 136;
const BOOKMARKS: u16 = 230;
const SWAP_PANES: u16 = 231;
const MIRROR_PANE: u16 = 232;
const SELECT_PATTERN: u16 = 233;
const DESELECT_PATTERN: u16 = 234;
const INVERT_SELECTION: u16 = 235;
const LEFT_UP: u16 = 121;
const RIGHT_UP: u16 = 122;
const LEFT_CLEAR: u16 = 125;
const RIGHT_CLEAR: u16 = 126;
const LEFT_FILTER: u16 = 151;
const RIGHT_FILTER: u16 = 152;
const LEFT_NEW_TAB: u16 = 181;
const RIGHT_NEW_TAB: u16 = 182;
const LEFT_CLOSE_TAB: u16 = 183;
const RIGHT_CLOSE_TAB: u16 = 184;
const LEFT_BACK: u16 = 185;
const RIGHT_BACK: u16 = 186;
const LEFT_FORWARD: u16 = 187;
const RIGHT_FORWARD: u16 = 188;
const PAIRS: u16 = 189;
const SCAN_TIMER: usize = 200;
const REFRESH_TIMER: usize = 210;
const UPDATE_TIMER: usize = 212;
const UPDATE_RETRY_TIMER: usize = 213;

enum Event {
    Directory(Update),
    Watch(usize, usize, Notice),
    Operation(&'static str, Changes, Result<bool>),
    TransferProgress(u64, crate::transfer::ProgressUpdate),
    TransferFinished(u64, crate::transfer::Report),
    PreviewFinished(usize, Option<crate::preview::Preview>),
    RenameReviewed(usize, std::io::Result<crate::batch_rename::Plan>),
    RenameFinished(crate::batch_rename::Report),
    HistoryLoaded(usize, std::io::Result<Vec<Arc<crate::undo::Group>>>),
    HistoryReviewed(usize, Vec<crate::undo::Check>),
    UndoFinished(std::io::Result<crate::undo::Applied>),
    UpdateChecked {
        manual: bool,
        result: std::result::Result<Option<crate::update::Release>, String>,
    },
    UpdateDownloaded(std::result::Result<crate::update::Prepared, String>),
    FolderSize(SizeResult),
}

struct Changes {
    folders: Vec<PathBuf>,
    rename: Option<Rename>,
    reveal: Option<(usize, usize, usize, Vec<u16>)>,
    history_error: Option<String>,
}

impl Changes {
    fn folder(folder: PathBuf) -> Self {
        Self {
            folders: vec![folder],
            rename: None,
            reveal: None,
            history_error: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum WatchState {
    #[default]
    Pending,
    Active,
    Unavailable,
}

type BatchNames = Arc<HashMap<Vec<u16>, Vec<u16>>>;

#[derive(Default)]
struct Listing {
    path: PathBuf,
    archive: Option<Arc<str>>,
    archive_index: Option<Arc<crate::archive::Index>>,
    location: usize,
    request: usize,
    view_request: usize,
    entries: Arc<Vec<Entry>>,
    rows: Rows,
    sort: Sort,
    query: Vec<u16>,
    loading: bool,
    complete: bool,
    projecting: bool,
    keep_viewport: bool,
    error: Option<String>,
    watch: WatchState,
    initial: Option<Arc<InitialScan>>,
    refresh_pending: bool,
    dirty: bool,
    pending_renames: Vec<Rename>,
    scan_renames: Vec<Rename>,
    display_renames: Vec<Rename>,
    batch_names: Option<BatchNames>,
    pending_batch_names: Option<BatchNames>,
    selection_epoch: usize,
    pending_reveal: Option<(usize, Vec<u16>)>,
    reveal: Option<(usize, Vec<u16>)>,
    restore: Option<Anchors>,
    filesystem_changes: usize,
    free_space: Option<u64>,
    folder_sizes: HashMap<Box<[u16]>, FolderSize>,
    sizing_folders: HashSet<Box<[u16]>>,
    selected_bytes: u64,
    selected_unmeasured_dirs: usize,
}

impl Listing {
    /// Drops the calculated sizes of matching folders. Returns whether any were dropped.
    fn forget_sizes(&mut self, changed: impl Fn(&[u16]) -> bool) -> bool {
        let before = self.folder_sizes.len() + self.sizing_folders.len();
        self.folder_sizes.retain(|name, _| !changed(name));
        self.sizing_folders.retain(|name| !changed(name));
        before != self.folder_sizes.len() + self.sizing_folders.len()
    }

    /// Drops the sizes of folders that are gone or have a new modified date.
    fn forget_outdated_sizes(&mut self, entries: &[Entry]) {
        if self.folder_sizes.is_empty() && self.sizing_folders.is_empty() {
            return;
        }
        let dates = |entries: &[Entry]| {
            entries
                .iter()
                .filter(|entry| entry.directory)
                .map(|entry| (entry.name.clone(), entry.write_time()))
                .collect::<HashMap<_, _>>()
        };
        let (before, after) = (dates(&self.entries), dates(entries));
        self.forget_sizes(|name| {
            after
                .get(name)
                .is_none_or(|date| before.get(name) != Some(date))
        });
    }

    fn ready(&self) -> bool {
        self.complete && !self.projecting && self.error.is_none()
    }

    fn disk_ready(&self) -> bool {
        self.archive.is_none() && self.ready()
    }
}

struct Pane {
    tabs: HWND,
    new_tab: HWND,
    close_tab: HWND,
    back: HWND,
    forward: HWND,
    drives: drives::DriveStrip,
    path: HWND,
    up: HWND,
    filter: HWND,
    clear: HWND,
    list: HWND,
    scanner: Scanner,
    watcher: Watcher,
    sizer: Sizer,
    size_epoch: Cell<usize>,
    listing: RefCell<Listing>,
    navigation: RefCell<Tabs>,
}

#[derive(Clone, Copy)]
enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Default)]
struct Layout {
    panes: [RECT; 2],
    gutter: RECT,
    footer: RECT,
}

struct App {
    window: HWND,
    panes: [Pane; 2],
    copy: HWND,
    archive_copy_label: Cell<bool>,
    move_: HWND,
    rename: HWND,
    create: HWND,
    recycle: HWND,
    view: HWND,
    pairs: HWND,
    transfer_button: HWND,
    transfers: transfers::Transfers,
    find_files: find_files::FindFiles,
    quick_view: quick_view::QuickView,
    batch_rename: batch_rename::BatchRename,
    inline_rename: inline_rename::InlineRename,
    file_interop: file_interop::FileInterop,
    undo_store: Arc<crate::undo::Store>,
    undo_history: undo_history::History,
    saved_pairs: RefCell<Vec<SavedPair>>,
    saved_bookmarks: RefCell<Vec<Bookmark>>,
    last_select_pattern: RefCell<OsString>,
    menu: HMENU,
    file_menu_brush: Cell<HBRUSH>,
    accessibility: Option<IAccPropServices>,
    active: Cell<usize>,
    drive_mask: Cell<Option<u32>>,
    dpi: Cell<u32>,
    font: Cell<HFONT>,
    theme: Cell<Theme>,
    show_hidden: Cell<bool>,
    palette: RefCell<paint::Palette>,
    layout: Cell<Layout>,
    split: Cell<f32>,
    dragging: Cell<bool>,
    right_drag: Cell<Option<context_menu::RightDrag>>,
    shell_menu: RefCell<shell_menu::ShellMenu>,
    changing_rows: Cell<bool>,
    icons: Option<Icons>,
    operation_active: Cell<bool>,
    operation_status: RefCell<String>,
    checking_update: Cell<bool>,
    downloading_update: Cell<bool>,
    update_note: Cell<&'static str>,
    available_update: RefCell<Option<crate::update::Release>>,
    pending_update: RefCell<Option<crate::update::Prepared>>,
    events: Receiver<Event>,
    sender: Sender<Event>,
    persist: bool,
    compare_worker: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for App {
    fn drop(&mut self) {
        self.revoke_file_interop();
        unsafe {
            let _ = DeleteObject(self.font.get().into());
            let _ = DestroyMenu(self.menu);
            let _ = DeleteObject(self.file_menu_brush.get().into());
        }
    }
}

pub fn startup_error(error: &str) {
    message(
        HWND::default(),
        "Filehelm could not start",
        error,
        MB_OK | MB_ICONERROR,
    );
}

fn message(owner: HWND, title: &str, text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let title = wide(title);
    let text = wide(text);
    unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
        )
    }
}

pub fn run() -> Result<()> {
    let _apartment = crate::file_data::Ole::enter()?;
    let workspace = Workspace::startup();
    unsafe {
        let window = create_window()?;
        let app = attach(window, &workspace)?;
        if app.register_file_interop().is_err() {
            app.revoke_file_interop();
            *app.operation_status.borrow_mut() = "Drag-and-drop unavailable".into();
        }
        app.activate_tab(0);
        app.activate_tab(1);
        let show = workspace
            .window
            .map_or(SW_SHOW, |placement| placement.restore(window));
        let _ = ShowWindow(window, show);
        app.focus_list(workspace.active_pane);
        app.start_automatic_updates();

        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                -1 => return Err(windows::core::Error::from_thread()),
                0 => break,
                _ => {
                    if let Some(panel) = [
                        app.transfers.window.get(),
                        app.find_files.window.get(),
                        app.quick_view.window.get(),
                        app.batch_rename.window.get(),
                        app.undo_history.window.get(),
                    ]
                    .into_iter()
                    .find(|panel| {
                        !panel.0.is_null()
                            && (msg.hwnd == *panel || IsChild(*panel, msg.hwnd).as_bool())
                    }) {
                        if !app.find_panel_key(panel, &msg)
                            && !app.quick_view_key(panel, &msg)
                            && !IsDialogMessageW(panel, &msg).as_bool()
                        {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        continue;
                    }
                    if app.inline_rename_key(&msg) {
                        continue;
                    }
                    if msg.message == WM_SYSKEYDOWN
                        && msg.lParam.0 & (1 << 29) != 0
                        && app.alt_key(VIRTUAL_KEY(msg.wParam.0 as u16))
                    {
                        continue;
                    }
                    if msg.message == WM_KEYDOWN && app.key(msg.hwnd, msg.wParam.0 as u16) {
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
    Ok(())
}

fn create_window() -> Result<HWND> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let controls = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES
                | ICC_STANDARD_CLASSES
                | ICC_TAB_CLASSES
                | ICC_PROGRESS_CLASS,
        };
        InitCommonControlsEx(&controls).ok()?;
        let class = w!("DualPaneWindow");
        let wc = WNDCLASSW {
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(instance), PCWSTR(1_usize as _))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))?,
            hInstance: instance,
            lpfnWndProc: Some(window_proc),
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(windows::core::Error::from_thread());
        }
        let dpi = GetDpiForSystem().max(96) as i32;
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("Filehelm"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1130 * dpi / 96,
            700 * dpi / 96,
            None,
            None,
            Some(instance),
            None,
        )?;
        if let Err(error) = file_menu::attach(window) {
            let _ = DestroyWindow(window);
            return Err(error);
        }
        Ok(window)
    }
}

fn attach(window: HWND, workspace: &Workspace) -> Result<Box<App>> {
    let app = Box::new(App::new(window, workspace)?);
    unsafe {
        SetWindowLongPtrW(window, GWLP_USERDATA, (&*app as *const App) as isize);
    }
    app.update_font();
    app.apply_theme();
    app.refresh_drives();
    app.rebuild_tabs(0);
    app.rebuild_tabs(1);
    Ok(app)
}
fn child(window: HWND, class: PCWSTR, label: PCWSTR, style: WINDOW_STYLE, id: u16) -> Result<HWND> {
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            label,
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            Some(window),
            Some(HMENU(id as usize as *mut c_void)),
            None,
            None,
        )
    }
}

fn button(window: HWND, label: PCWSTR, id: u16) -> Result<HWND> {
    child(
        window,
        w!("Button"),
        label,
        WINDOW_STYLE(BS_OWNERDRAW as u32),
        id,
    )
}

fn menu_label(menu: HMENU, id: u16, label: PCWSTR) -> Result<()> {
    unsafe { AppendMenuW(menu, MF_STRING, id as usize, label) }
}

fn name_accessible_controls(panes: &[Pane; 2]) -> Option<IAccPropServices> {
    let service: IAccPropServices =
        unsafe { CoCreateInstance(&CLSID_AccPropServices, None, CLSCTX_INPROC_SERVER) }.ok()?;
    for (index, (control, names)) in panes.iter().enumerate().flat_map(|(index, pane)| {
        pane.accessible_controls()
            .into_iter()
            .map(move |entry| (index, entry))
    }) {
        for property in [Name_Property_GUID, PROPID_ACC_NAME] {
            unsafe {
                let _ = service.SetHwndPropStr(
                    control,
                    OBJID_CLIENT.0 as u32,
                    CHILDID_SELF,
                    property,
                    names[index],
                );
            }
        }
    }
    Some(service)
}

impl Pane {
    fn accessible_controls(&self) -> [(HWND, [PCWSTR; 2]); 8] {
        [
            (self.path, [w!("Left folder path"), w!("Right folder path")]),
            (
                self.filter,
                [
                    w!("Filter left folder by filename"),
                    w!("Filter right folder by filename"),
                ],
            ),
            (
                self.list,
                [w!("Left folder contents"), w!("Right folder contents")],
            ),
            (self.tabs, [w!("Left folder tabs"), w!("Right folder tabs")]),
            (self.new_tab, [w!("New left tab"), w!("New right tab")]),
            (
                self.close_tab,
                [w!("Close left tab"), w!("Close right tab")],
            ),
            (self.back, [w!("Back in left tab"), w!("Back in right tab")]),
            (
                self.forward,
                [w!("Forward in left tab"), w!("Forward in right tab")],
            ),
        ]
    }
    fn new(
        window: HWND,
        index: usize,
        sender: Sender<Event>,
        icons: Option<&Icons>,
        navigation: Tabs,
    ) -> Result<Self> {
        let tabs = child(
            window,
            WC_TABCONTROLW,
            PCWSTR::null(),
            WS_TABSTOP | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WINDOW_STYLE(TCS_FIXEDWIDTH),
            161 + index as u16,
        )?;
        let new_tab = button(window, w!("+"), LEFT_NEW_TAB + index as u16)?;
        let close_tab = button(window, w!("×"), LEFT_CLOSE_TAB + index as u16)?;
        let back = button(window, w!("←"), LEFT_BACK + index as u16)?;
        let forward = button(window, w!("→"), LEFT_FORWARD + index as u16)?;
        let drives = drives::DriveStrip::new(window, index)?;
        let path = child(
            window,
            w!("Edit"),
            PCWSTR::null(),
            WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            131 + index as u16,
        )?;
        let up = button(window, w!("Up"), LEFT_UP + index as u16)?;
        let filter = child(
            window,
            w!("Edit"),
            PCWSTR::null(),
            WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            LEFT_FILTER + index as u16,
        )?;
        let clear = button(window, w!("Clear"), LEFT_CLEAR + index as u16)?;
        send(filter, EM_SETLIMITTEXT, 255, 0);
        let list = child(
            window,
            WC_LISTVIEWW,
            PCWSTR::null(),
            WS_TABSTOP
                | WINDOW_STYLE(
                    LVS_REPORT
                        | LVS_OWNERDATA
                        | LVS_SHOWSELALWAYS
                        | LVS_SHAREIMAGELISTS
                        | LVS_EDITLABELS,
                ),
            141 + index as u16,
        )?;
        send(path, EM_SETLIMITTEXT, 32767, 0);
        send(list, CCM_SETUNICODEFORMAT, 1, 0);
        send(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            0,
            (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_LABELTIP) as isize,
        );
        if let Some(icons) = icons {
            send(
                list,
                LVM_SETIMAGELIST,
                LVSIL_SMALL as usize,
                icons.list as isize,
            );
        }
        for (index, (label, format)) in [
            (w!("Name"), LVCFMT_LEFT),
            (w!("Ext"), LVCFMT_LEFT),
            (w!("Size"), LVCFMT_RIGHT),
            (w!("Modified"), LVCFMT_LEFT),
        ]
        .into_iter()
        .enumerate()
        {
            let mut column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_FMT | LVCF_WIDTH,
                fmt: format,
                cx: 60,
                pszText: PWSTR(label.as_ptr().cast_mut()),
                ..Default::default()
            };
            send(
                list,
                LVM_INSERTCOLUMNW,
                index,
                (&mut column as *mut LVCOLUMNW) as isize,
            );
        }
        let owner = window.0 as usize;
        let scan_sender = sender.clone();
        let scanner = Scanner::start(index, move |update| {
            if scan_sender.send(Event::Directory(update)).is_ok() {
                wake(owner);
            }
        })
        .map_err(|error| windows::core::Error::new(E_FAIL, error.to_string()))?;
        let watch_sender = sender.clone();
        let watcher = Watcher::start(index, move |id, notice| {
            if watch_sender.send(Event::Watch(index, id, notice)).is_ok() {
                wake(owner);
            }
        })?;
        let sizer = Sizer::new(index, move |result| {
            if sender.send(Event::FolderSize(result)).is_ok() {
                wake(owner);
            }
        });
        Ok(Self {
            tabs,
            new_tab,
            close_tab,
            back,
            forward,
            drives,
            path,
            up,
            filter,
            clear,
            list,
            scanner,
            watcher,
            sizer,
            size_epoch: Cell::new(0),
            listing: RefCell::new(Listing::default()),
            navigation: RefCell::new(navigation),
        })
    }

    fn count(&self) -> usize {
        send(self.list, LVM_GETSELECTEDCOUNT, 0, 0) as usize
    }

    fn item(&self, index: isize) -> Option<(PathBuf, bool)> {
        let listing = self.listing.borrow();
        let row = listing.rows.get(index as usize)?;
        Some((listing.path.join(row.filename()), row.directory))
    }

    fn selected_paths(&self) -> (PathBuf, Vec<PathBuf>) {
        let listing = self.listing.borrow();
        let paths = self
            .selection()
            .filter_map(|row| listing.rows.get(row))
            .map(|row| listing.path.join(row.filename()))
            .collect();
        (listing.path.clone(), paths)
    }

    fn selection(&self) -> impl Iterator<Item = usize> + '_ {
        let mut previous = -1;
        std::iter::from_fn(move || {
            previous = send(
                self.list,
                LVM_GETNEXTITEM,
                previous as usize,
                LVNI_SELECTED as isize,
            );
            usize::try_from(previous).ok()
        })
    }
}

impl App {
    fn new(window: HWND, workspace: &Workspace) -> Result<Self> {
        let (sender, events) = mpsc::channel();
        let icons = Icons::load();
        let panes = [
            Pane::new(
                window,
                0,
                sender.clone(),
                icons.as_ref(),
                workspace.panes[0].snapshot(),
            )?,
            Pane::new(
                window,
                1,
                sender.clone(),
                icons.as_ref(),
                workspace.panes[1].snapshot(),
            )?,
        ];
        let copy = button(window, w!("F5   Copy"), COPY)?;
        let move_ = button(window, w!("F6   Move"), MOVE)?;
        let rename = button(window, w!("F2   Rename"), RENAME)?;
        let create = button(window, w!("F7   Folder"), CREATE_FOLDER)?;
        let recycle = button(window, w!("Del   Recycle"), RECYCLE)?;
        let view = button(window, w!("View   ▾"), VIEW)?;
        let pairs = button(window, w!("Pairs…"), PAIRS)?;
        let transfer_button = button(window, w!("Transfers"), TRANSFERS)?;
        let menu = unsafe {
            let menu = CreatePopupMenu()?;
            menu_label(menu, REFRESH, w!("&Refresh active pane\tCtrl+R"))?;
            menu_label(
                menu,
                drives::DRIVE_MENU,
                w!("&Drives in active pane…\tCtrl+D"),
            )?;
            menu_label(menu, FIND_FILES, w!("&Find files…\tAlt+F7"))?;
            menu_label(menu, QUICK_VIEW, w!("&Quick View…\tF3"))?;
            menu_label(menu, PACK_ZIP, w!("Pack to &ZIP…\tAlt+F5"))?;
            menu_label(menu, UNPACK, w!("&Unpack archives…\tAlt+F9"))?;
            menu_label(menu, BATCH_RENAME, w!("&Batch Rename…\tCtrl+M"))?;
            menu_label(menu, COMPARE, w!("Compare &folders…\tCtrl+Shift+C"))?;
            menu_label(menu, BOOKMARKS, w!("&Bookmarks…\tCtrl+B"))?;
            menu_label(menu, SWAP_PANES, w!("S&wap panes\tCtrl+U"))?;
            menu_label(menu, MIRROR_PANE, w!("&Mirror to opposite pane\tCtrl+="))?;
            menu_label(menu, TRANSFERS, w!("&Transfers\tCtrl+J"))?;
            menu_label(menu, OP_HISTORY, w!("Operation &History…\tCtrl+Z"))?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            menu_label(menu, CLIP_CUT, w!("Cu&t files\tCtrl+X"))?;
            menu_label(menu, CLIP_COPY, w!("Cop&y files\tCtrl+C"))?;
            menu_label(menu, CLIP_PASTE, w!("&Paste files\tCtrl+V"))?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            menu_label(menu, SELECT_PATTERN, w!("Select by pa&ttern…\tNum +"))?;
            menu_label(menu, DESELECT_PATTERN, w!("&Deselect by pattern…\tNum -"))?;
            menu_label(menu, INVERT_SELECTION, w!("&Invert selection\tNum *"))?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            menu_label(
                menu,
                context_menu::COPY_PATH,
                w!("Copy pat&h(s)\tShift+Alt+C"),
            )?;
            menu_label(
                menu,
                context_menu::OPEN_TERMINAL,
                w!("Open in &Terminal\tAlt+T"),
            )?;
            menu_label(
                menu,
                context_menu::OPEN_EXPLORER,
                w!("Open in File &Explorer"),
            )?;
            menu_label(menu, context_menu::PROPERTIES, w!("Pr&operties\tAlt+Enter"))?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            menu_label(menu, SORT_NAME, w!("Sort by &name\tCtrl+1"))?;
            menu_label(menu, SORT_EXTENSION, w!("Sort by e&xtension\tCtrl+4"))?;
            menu_label(menu, SORT_SIZE, w!("Sort by si&ze\tCtrl+2"))?;
            menu_label(menu, SORT_MODIFIED, w!("Sort by &modified\tCtrl+3"))?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            menu_label(menu, SHOW_HIDDEN, w!("Show &hidden items\tCtrl+H"))?;
            menu_label(
                menu,
                CALC_FOLDER_SIZES,
                w!("Calculate folder si&zes\tAlt+Shift+Enter"),
            )?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            menu_label(menu, SYSTEM, w!("&System theme"))?;
            menu_label(menu, LIGHT, w!("&Light theme"))?;
            menu_label(menu, DARK, w!("&Dark theme"))?;
            menu
        };
        let accessibility = name_accessible_controls(&panes);
        let app = Self {
            window,
            panes,
            copy,
            archive_copy_label: Cell::new(false),
            move_,
            rename,
            create,
            recycle,
            view,
            pairs,
            transfer_button,
            transfers: Default::default(),
            find_files: Default::default(),
            quick_view: Default::default(),
            batch_rename: Default::default(),
            inline_rename: Default::default(),
            file_interop: Default::default(),
            undo_store: Arc::new(crate::undo::Store::new(workspace.persist)),
            undo_history: Default::default(),
            saved_pairs: RefCell::new(workspace.pairs.clone()),
            saved_bookmarks: RefCell::new(workspace.bookmarks.clone()),
            last_select_pattern: RefCell::new(OsString::new()),
            menu,
            file_menu_brush: Cell::default(),
            accessibility,
            active: Cell::new(0),
            drive_mask: Cell::default(),
            dpi: Cell::new(unsafe { GetDpiForWindow(window) }.max(96)),
            font: Cell::new(HFONT::default()),
            theme: Cell::new(workspace.theme),
            show_hidden: Cell::new(workspace.show_hidden),
            palette: RefCell::new(paint::Palette::new(workspace.theme)),
            layout: Cell::new(Layout::default()),
            split: Cell::new(workspace.split),
            dragging: Cell::new(false),
            right_drag: Cell::new(None),
            shell_menu: RefCell::default(),
            changing_rows: Cell::new(false),
            icons,
            operation_active: Cell::new(false),
            operation_status: RefCell::new(String::new()),
            checking_update: Cell::new(false),
            downloading_update: Cell::new(false),
            update_note: Cell::new(""),
            available_update: RefCell::default(),
            pending_update: RefCell::default(),
            events,
            sender,
            persist: workspace.persist,
            compare_worker: Arc::default(),
        };
        for pane in &app.panes {
            unsafe {
                SetWindowSubclass(pane.list, Some(control_proc), 1, window.0 as usize).ok()?;
                SetWindowSubclass(pane.tabs, Some(paint::tab_proc), 1, window.0 as usize).ok()?;
            }
        }
        Ok(app)
    }

    fn status_changed(&self) {
        let layout = self.layout.get();
        unsafe {
            for pane in layout.panes {
                let rect = RECT {
                    top: pane.bottom - self.scale(29),
                    ..pane
                };
                let _ = InvalidateRect(Some(self.window), Some(&rect), false);
            }
            let _ = InvalidateRect(Some(self.window), Some(&layout.footer), false);
        }
        let source = self.active.get();
        let destination = self.panes[1 - source].listing.borrow();
        let origin = self.panes[source].listing.borrow();
        let ready = !self.operation_active.get() && origin.disk_ready();
        let in_archive = origin.archive.is_some();
        let selected = self.panes[source].count();
        let enabled = origin.ready()
            && self.can_queue_transfer()
            && destination.complete
            && destination.error.is_none()
            && destination.archive.is_none()
            && origin.path != destination.path
            && selected > 0;
        drop(origin);
        drop(destination);
        unsafe {
            let _ = EnableWindow(self.copy, enabled);
            let _ = EnableWindow(self.move_, enabled && !in_archive);
            let copy = if in_archive {
                w!("F5 Extract")
            } else {
                w!("F5   Copy")
            };
            if self.archive_copy_label.replace(in_archive) != in_archive {
                let _ = SetWindowTextW(self.copy, copy);
            }
            let _ = EnableWindow(self.rename, ready && selected == 1);
            let _ = EnableWindow(self.create, ready);
            let _ = EnableWindow(self.recycle, ready && selected > 0);
        }
        for pane in &self.panes {
            let clear = !pane.listing.borrow().query.is_empty();
            unsafe {
                let _ = EnableWindow(pane.clear, clear);
            }
        }
    }

    fn active(&self, index: usize) {
        if self.active.replace(index) != index {
            unsafe {
                let _ = InvalidateRect(Some(self.window), None, false);
                for pane in &self.panes {
                    let _ = InvalidateRect(Some(pane.tabs), None, false);
                }
            }
            self.status_changed();
        }
    }

    fn focus_list(&self, index: usize) {
        self.active(index);
        unsafe {
            let _ = SetFocus(Some(self.panes[index].list));
        }
    }

    fn navigate(&self, index: usize, path: PathBuf) {
        let pane = &self.panes[index];
        let path = match std::path::absolute(path) {
            Ok(path) => path,
            Err(error) => {
                message(
                    self.window,
                    "Invalid path",
                    &error.to_string(),
                    MB_OK | MB_ICONWARNING,
                );
                return;
            }
        };
        if pane.listing.borrow().archive.is_none() && pane.listing.borrow().path == path {
            self.refresh(index);
            return;
        }
        self.capture_tab(index);
        pane.navigation
            .borrow_mut()
            .current_mut()
            .go(Location::new(path));
        self.activate_tab(index);
    }

    fn show_location(&self, index: usize, place: Location, sort: Sort) {
        let pane = &self.panes[index];
        let Location {
            path,
            archive,
            query,
            anchors,
        } = place;
        pane.drives.set_path(&path);
        let filter_text = wide(OsString::from_wide(&query));
        self.kill_timer(SCAN_TIMER + index);
        self.kill_timer(REFRESH_TIMER + index);
        let size_epoch = pane.size_epoch.get().wrapping_add(1);
        pane.size_epoch.set(size_epoch);
        pane.sizer.cancel(size_epoch);
        let (location, initial, cached, request) = {
            let mut listing = pane.listing.borrow_mut();
            let request = listing.request.wrapping_add(1);
            let cached = (archive.is_some() && listing.path == path)
                .then(|| listing.archive_index.take())
                .flatten();
            let initial = archive
                .is_none()
                .then(|| pane.scanner.prepare_initial(request, path.clone()));
            *listing = Listing {
                path: path.clone(),
                archive: archive.clone(),
                location: listing.location.wrapping_add(1),
                request,
                view_request: listing.view_request.wrapping_add(1),
                sort,
                query,
                restore: (!anchors.is_empty()).then_some(anchors),
                loading: true,
                initial: initial.clone(),
                ..Listing::default()
            };
            pane.scanner.cancel_view(listing.view_request);
            (listing.location, initial, cached, request)
        };
        self.changing_rows.set(true);
        send(pane.list, LVM_SETITEMCOUNT, 0, 0);
        self.changing_rows.set(false);
        self.show_pane_path(index);
        unsafe {
            let _ = SetWindowTextW(pane.filter, PCWSTR(filter_text.as_ptr()));
            let _ = EnableWindow(pane.up, archive.is_some() || parent_of(&path).is_some());
        }
        if let Some(initial) = initial {
            pane.watcher.watch(location, path, Some(initial));
            // Give the watch a chance to arm before enumerating. A slow or unsupported
            // watch never gets to hold up directory browsing.
            if !self.timer(SCAN_TIMER + index, 75) {
                self.start_initial_scan(index);
            }
        } else {
            pane.watcher.suspend();
            let to_read = cached.is_none().then_some(path);
            pane.scanner.open_archive(request, to_read);
            if let Some(cached) = cached {
                self.finish_archive(index, request, Ok(cached));
            }
        }
        self.status_changed();
        self.update_quick_view_navigation();
    }

    fn timer(&self, id: usize, milliseconds: u32) -> bool {
        unsafe { SetTimer(Some(self.window), id, milliseconds, None) != 0 }
    }

    fn kill_timer(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.window), id);
        }
    }

    fn start_initial_scan(&self, index: usize) {
        let pane = &self.panes[index];
        self.kill_timer(SCAN_TIMER + index);
        if let Some(initial) = pane.listing.borrow_mut().initial.take() {
            initial.start();
        }
    }

    fn queue_refresh(&self, index: usize) {
        let pane = &self.panes[index];
        let mut listing = pane.listing.borrow_mut();
        listing.dirty = true;
        if listing.loading
            || listing.refresh_pending
            || self.batch_running_in(&listing.path)
            || self.undo_running_in(&listing.path)
        {
            return;
        }
        listing.refresh_pending = self.timer(REFRESH_TIMER + index, 100);
        let queued = listing.refresh_pending;
        drop(listing);
        if !queued {
            self.scan_dirty_folder(index);
        }
    }

    fn scan_dirty_folder(&self, index: usize) {
        self.kill_timer(REFRESH_TIMER + index);
        let mut listing = self.panes[index].listing.borrow_mut();
        listing.refresh_pending = false;
        let scan = listing.dirty && !listing.loading;
        drop(listing);
        if scan {
            self.scan_folder(index);
        }
    }

    fn scan_folder(&self, index: usize) {
        let pane = &self.panes[index];
        self.kill_timer(REFRESH_TIMER + index);
        let mut listing = pane.listing.borrow_mut();
        if self.batch_running_in(&listing.path) || self.undo_running_in(&listing.path) {
            listing.dirty = true;
            listing.refresh_pending = false;
            return;
        }
        listing.request = listing.request.wrapping_add(1);
        listing.loading = true;
        listing.dirty = false;
        listing.refresh_pending = false;
        let pending = std::mem::take(&mut listing.pending_renames);
        add_renames(&mut listing.scan_renames, pending);
        pane.scanner.refresh(listing.request, listing.path.clone());
        drop(listing);
        self.status_changed();
    }

    fn receive_watch(&self, index: usize, location: usize, notice: Notice) {
        let mut listing = self.panes[index].listing.borrow_mut();
        if listing.location != location {
            return;
        }
        let initial = listing.initial.is_some();
        let changed = matches!(notice, Notice::Changed(_)).then(|| listing.path.clone());
        let refresh = match notice {
            Notice::Armed { reconcile } => {
                listing.watch = WatchState::Active;
                reconcile
            }
            Notice::Changed(renames) => {
                listing.filesystem_changes = listing.filesystem_changes.wrapping_add(1);
                add_renames(&mut listing.pending_renames, renames);
                true
            }
            Notice::Unavailable => {
                let was_active = listing.watch == WatchState::Active;
                listing.watch = WatchState::Unavailable;
                was_active
            }
        };
        drop(listing);
        if let Some(folder) = changed {
            self.forget_folder_sizes(&[folder]);
        }
        if initial {
            self.start_initial_scan(index);
        }
        if refresh {
            self.queue_refresh(index);
        }
        self.status_changed();
    }
    fn parent(&self, index: usize) {
        if self.archive_parent(index) {
            self.focus_list(index);
            return;
        }
        let parent = parent_of(&self.panes[index].listing.borrow().path);
        if let Some(parent) = parent {
            self.navigate(index, parent);
        }
        self.focus_list(index);
    }

    fn refresh(&self, index: usize) {
        let pane = &self.panes[index];
        let mut listing = pane.listing.borrow_mut();
        if listing.archive.is_some() {
            listing.request = listing.request.wrapping_add(1);
            listing.loading = true;
            listing.complete = false;
            listing.error = None;
            listing.archive_index = None;
            pane.scanner
                .open_archive(listing.request, Some(listing.path.clone()));
            drop(listing);
            self.status_changed();
            return;
        }
        if listing.initial.is_some() {
            drop(listing);
            self.start_initial_scan(index);
            return;
        }
        if listing.watch == WatchState::Unavailable {
            listing.watch = WatchState::Pending;
            pane.watcher
                .watch(listing.location, listing.path.clone(), None);
        }
        let size_epoch = pane.size_epoch.get().wrapping_add(1);
        pane.size_epoch.set(size_epoch);
        pane.sizer.cancel(size_epoch);
        listing.folder_sizes.clear();
        listing.sizing_folders.clear();
        drop(listing);
        self.scan_folder(index);
    }
    fn open_row(&self, index: usize, row: isize) {
        let pane = &self.panes[index];
        if pane.listing.borrow().projecting {
            return;
        }
        if self.open_archive_row(index, row) {
            return;
        }
        if let Some((path, directory)) = pane.item(row) {
            if directory {
                self.navigate(index, path);
            } else if let Err(error) = shell::open(self.window, &path) {
                message(
                    self.window,
                    "Could not open file",
                    &error.message(),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    }

    fn receive_directory(
        &self,
        index: usize,
        id: usize,
        preview: bool,
        entries: Result<Vec<Entry>>,
        free_space: Option<u64>,
    ) {
        let mut listing = self.panes[index].listing.borrow_mut();
        if listing.request != id {
            return;
        }
        listing.loading = preview;
        let changed = match entries {
            Ok(entries) => {
                listing.forget_outdated_sizes(&entries);
                listing.entries = Arc::new(entries);
                listing.complete = !preview;
                listing.error = None;
                if !preview {
                    listing.free_space = free_space;
                    let aliases = std::mem::take(&mut listing.scan_renames);
                    add_renames(&mut listing.display_renames, aliases);
                    if let Some(names) = listing.pending_batch_names.take() {
                        listing.batch_names = Some(names);
                    }
                    if let Some(reveal) = listing.pending_reveal.take() {
                        listing.reveal = Some(reveal);
                    }
                }
                true
            }
            Err(error) => {
                listing.error = Some(error.message().trim().to_owned());
                false
            }
        };
        let dirty = listing.dirty;
        drop(listing);
        if changed {
            self.request_view(index, true);
        }
        if dirty && !preview {
            self.queue_refresh(index);
        }
        self.status_changed();
    }

    fn filter_changed(&self, index: usize) {
        let pane = &self.panes[index];
        let mut query = wide(window_text(pane.filter));
        query.pop();
        let mut listing = pane.listing.borrow_mut();
        if listing.query == query {
            return;
        }
        listing.query = query;
        listing.restore = None;
        drop(listing);
        self.request_view(index, false);
    }

    fn clear_filter(&self, index: usize) {
        unsafe {
            let _ = SetWindowTextW(self.panes[index].filter, w!(""));
        }
        self.focus_list(index);
    }

    fn sort_by(&self, index: usize, column: Column) {
        let pane = &self.panes[index];
        let mut listing = pane.listing.borrow_mut();
        let descending = if listing.sort.column == column {
            !listing.sort.descending
        } else {
            column == Column::Modified
        };
        listing.sort = Sort { column, descending };
        listing.restore = None;
        drop(listing);
        self.update_sort_header(index);
        self.request_view(index, false);
    }

    fn update_sort_header(&self, index: usize) {
        let pane = &self.panes[index];
        let sort = pane.listing.borrow().sort;
        let header = HWND(send(pane.list, LVM_GETHEADER, 0, 0) as _);
        for column in 0..Column::ALL.len() {
            let mut item = HDITEMW {
                mask: HDI_FORMAT,
                ..Default::default()
            };
            if send(
                header,
                HDM_GETITEMW,
                column,
                (&mut item as *mut HDITEMW) as isize,
            ) != 0
            {
                item.fmt.0 &= !(HDF_SORTUP.0 | HDF_SORTDOWN.0);
                if sort.column.index() == column {
                    item.fmt.0 |= if sort.descending {
                        HDF_SORTDOWN.0
                    } else {
                        HDF_SORTUP.0
                    };
                }
                send(
                    header,
                    HDM_SETITEMW,
                    column,
                    (&item as *const HDITEMW) as isize,
                );
            }
        }
        unsafe {
            let _ = InvalidateRect(Some(header), None, false);
        }
    }

    fn request_view(&self, index: usize, keep_viewport: bool) {
        let pane = &self.panes[index];
        let mut listing = pane.listing.borrow_mut();
        listing.view_request = listing.view_request.wrapping_add(1);
        let id = listing.view_request;
        let entries = listing.entries.clone();
        let sort = listing.sort;
        let query = listing.query.clone();
        let show_hidden = self.show_hidden.get() || listing.archive.is_some();
        let folder_sizes =
            (sort.column == Column::Size && !listing.folder_sizes.is_empty()).then(|| {
                Arc::new(
                    listing
                        .folder_sizes
                        .iter()
                        .map(|(name, size)| (name.clone(), size.bytes))
                        .collect::<HashMap<_, _>>(),
                )
            });
        listing.projecting =
            !entries.is_empty() && (sort != Sort::default() || !query.is_empty() || !show_hidden);
        listing.keep_viewport = keep_viewport;
        let projecting = listing.projecting;
        drop(listing);
        if projecting {
            pane.scanner
                .project(id, entries, sort, query, show_hidden, folder_sizes);
            self.status_changed();
        } else {
            pane.scanner.cancel_view(id);
            self.apply_rows(index, Rows::all(entries));
        }
    }

    fn refresh_selection_summary(&self, index: usize) {
        let pane = &self.panes[index];
        let selected = pane.count();
        let mut listing = pane.listing.borrow_mut();
        if selected == 0 {
            listing.selected_bytes = 0;
            listing.selected_unmeasured_dirs = 0;
            return;
        }
        let mut bytes = 0_u64;
        let mut unmeasured = 0_usize;
        if selected == listing.rows.len() {
            for entry in listing.rows.iter() {
                if !entry.directory {
                    bytes = bytes.saturating_add(entry.size);
                } else if let Some(size) = listing.folder_sizes.get(&entry.name) {
                    bytes = bytes.saturating_add(size.bytes);
                } else {
                    unmeasured += 1;
                }
            }
        } else {
            for row in pane.selection() {
                if let Some(entry) = listing.rows.get(row) {
                    if !entry.directory {
                        bytes = bytes.saturating_add(entry.size);
                    } else if let Some(size) = listing.folder_sizes.get(&entry.name) {
                        bytes = bytes.saturating_add(size.bytes);
                    } else {
                        unmeasured += 1;
                    }
                }
            }
        }
        listing.selected_bytes = bytes;
        listing.selected_unmeasured_dirs = unmeasured;
    }

    fn calculate_focused_folder_size(&self, index: usize) {
        let pane = &self.panes[index];
        let focused = send(
            pane.list,
            LVM_GETNEXTITEM,
            usize::MAX,
            LVNI_FOCUSED as isize,
        );
        if focused < 0 {
            return;
        }
        let mut listing = pane.listing.borrow_mut();
        if !listing.disk_ready() {
            return;
        }
        let Some(entry) = listing.rows.get(focused as usize) else {
            return;
        };
        if !entry.directory {
            return;
        }
        let name = entry.name.clone();
        if listing.folder_sizes.contains_key(&name) || listing.sizing_folders.contains(&name) {
            return;
        }
        let path = listing.path.join(entry.filename());
        listing.sizing_folders.insert(name.clone());
        drop(listing);
        pane.sizer
            .enqueue(pane.size_epoch.get(), vec![(name, path)]);
        unsafe {
            let _ = InvalidateRect(Some(pane.list), None, false);
        }
        self.status_changed();
    }

    fn calculate_selected_folder_sizes(&self, index: usize) {
        let pane = &self.panes[index];
        let selected_rows: Vec<usize> = pane.selection().collect();
        let items = {
            let mut listing = pane.listing.borrow_mut();
            let listing = &mut *listing;
            if !listing.disk_ready() {
                return;
            }
            let mut items = Vec::new();
            for row in selected_rows {
                if let Some(entry) = listing.rows.get(row)
                    && entry.directory
                {
                    let name = entry.name.clone();
                    if !listing.folder_sizes.contains_key(&name)
                        && listing.sizing_folders.insert(name.clone())
                    {
                        let path = listing.path.join(entry.filename());
                        items.push((name, path));
                    }
                }
            }
            items
        };
        if items.is_empty() {
            self.calculate_focused_folder_size(index);
            return;
        }
        pane.sizer.enqueue(pane.size_epoch.get(), items);
        unsafe {
            let _ = InvalidateRect(Some(pane.list), None, false);
        }
        self.status_changed();
    }

    fn calculate_all_folder_sizes(&self, index: usize) {
        let pane = &self.panes[index];
        let items = {
            let mut listing = pane.listing.borrow_mut();
            let listing = &mut *listing;
            if !listing.disk_ready() {
                return;
            }
            let mut items = Vec::new();
            for entry in listing.rows.iter() {
                if entry.directory {
                    let name = entry.name.clone();
                    if !listing.folder_sizes.contains_key(&name)
                        && listing.sizing_folders.insert(name.clone())
                    {
                        let path = listing.path.join(entry.filename());
                        items.push((name, path));
                    }
                }
            }
            items
        };
        if items.is_empty() {
            return;
        }
        pane.sizer.enqueue(pane.size_epoch.get(), items);
        unsafe {
            let _ = InvalidateRect(Some(pane.list), None, false);
        }
        self.status_changed();
    }

    fn receive_folder_size(&self, result: SizeResult) {
        let pane = &self.panes[result.pane];
        if pane.size_epoch.get() != result.location {
            return;
        }
        let sort_by_size = {
            let mut listing = pane.listing.borrow_mut();
            // The folder changed while it was being measured.
            if !listing.sizing_folders.remove(&result.name)
                && !listing.folder_sizes.contains_key(&result.name)
            {
                return;
            }
            listing.folder_sizes.insert(result.name, result.size);
            listing.sort.column == Column::Size
        };
        self.refresh_selection_summary(result.pane);
        if sort_by_size {
            self.request_view(result.pane, true);
        } else {
            unsafe {
                let _ = InvalidateRect(Some(pane.list), None, false);
            }
            self.status_changed();
        }
    }

    /// Drops the sizes of listed folders that contain any of the changed paths.
    fn forget_folder_sizes(&self, changed: &[PathBuf]) {
        for (index, pane) in self.panes.iter().enumerate() {
            let mut listing = pane.listing.borrow_mut();
            if listing.folder_sizes.is_empty() && listing.sizing_folders.is_empty() {
                continue;
            }
            let names = changed
                .iter()
                .filter_map(|path| child_toward(&listing.path, path))
                .collect::<HashSet<_>>();
            if names.is_empty()
                || !listing.forget_sizes(|name| names.contains(&folded(&name[..name.len() - 1])))
            {
                continue;
            }
            let sort_by_size = listing.sort.column == Column::Size;
            drop(listing);
            self.refresh_selection_summary(index);
            if sort_by_size {
                self.request_view(index, true);
            }
            unsafe {
                let _ = InvalidateRect(Some(pane.list), None, false);
            }
            self.status_changed();
        }
    }

    fn toggle_hidden(&self) {
        let show = !self.show_hidden.get();
        self.show_hidden.set(show);
        for index in 0..2 {
            self.request_view(index, true);
        }
    }

    fn apply_rows(&self, index: usize, rows: Rows) {
        let pane = &self.panes[index];
        let native_focus = send(
            pane.list,
            LVM_GETNEXTITEM,
            usize::MAX,
            LVNI_FOCUSED as isize,
        );
        let native_top = send(pane.list, LVM_GETTOPINDEX, 0, 0);
        let listing = pane.listing.borrow();
        let restore = if listing.complete {
            listing.restore.as_ref()
        } else {
            None
        };
        let name_at = |row: isize| {
            listing.rows.get(row as usize).map(|row| {
                let name = listing
                    .batch_names
                    .as_ref()
                    .and_then(|names| names.get(row.name.as_ref()))
                    .map_or(row.name.as_ref(), Vec::as_slice);
                renamed(name, &listing.display_renames)
            })
        };
        let selected = pane
            .selection()
            .filter_map(|row| name_at(row as isize))
            .collect::<HashSet<_>>();
        let focused = if listing.keep_viewport || !selected.is_empty() {
            name_at(native_focus)
        } else {
            None
        };
        let top = if listing.keep_viewport {
            name_at(native_top)
        } else {
            None
        };
        let reveal = listing
            .reveal
            .as_ref()
            .filter(|(epoch, _)| *epoch == listing.selection_epoch)
            .map(|(_, name)| name.as_slice());
        let restored = restore
            .map(|state| state.selected_names().collect::<HashSet<_>>())
            .unwrap_or_default();
        let total = rows.len();
        let keep_viewport = listing.keep_viewport || restore.is_some();
        let fallback_top = restore.map_or(native_top.max(0) as usize, |state| state.top_index);
        let mut selected_rows = Vec::new();
        let mut focused_row = None;
        let mut top_row = None;
        let mut reveal_row = None;
        if !selected.is_empty()
            || focused.is_some()
            || top.is_some()
            || reveal.is_some()
            || restore.is_some()
        {
            for (row, entry) in rows.iter().enumerate() {
                if let Some(state) = restore {
                    let name = &entry.name[..entry.name.len() - 1];
                    if restored.contains(name) {
                        selected_rows.push(row);
                    }
                    if name == state.focused {
                        focused_row = Some(row);
                    }
                    if name == state.top {
                        top_row = Some(row);
                    }
                } else {
                    if selected.contains(entry.name.as_ref()) {
                        selected_rows.push(row);
                    }
                    if focused == Some(entry.name.as_ref()) {
                        focused_row = Some(row);
                    }
                    if top == Some(entry.name.as_ref()) {
                        top_row = Some(row);
                    }
                }
                if reveal == Some(entry.name.as_ref()) {
                    reveal_row = Some(row);
                }
            }
        }
        drop(listing);
        {
            let mut listing = pane.listing.borrow_mut();
            listing.rows = rows;
            listing.projecting = false;
            listing.display_renames.clear();
            listing.reveal = None;
            if listing.complete {
                listing.restore = None;
                listing.batch_names = None;
            }
        }
        self.changing_rows.set(true);
        item_state(
            pane.list,
            usize::MAX,
            LIST_VIEW_ITEM_STATE_FLAGS(0),
            LVIS_SELECTED,
        );
        if native_focus >= 0 {
            item_state(
                pane.list,
                native_focus as usize,
                LIST_VIEW_ITEM_STATE_FLAGS(0),
                LVIS_FOCUSED,
            );
        }
        send(pane.list, LVM_SETITEMCOUNT, total, LVSICF_NOSCROLL as isize);
        if let Some(row) = reveal_row {
            item_state(pane.list, row, LVIS_SELECTED, LVIS_SELECTED);
        } else if total > 0 && selected_rows.len() == total {
            item_state(pane.list, usize::MAX, LVIS_SELECTED, LVIS_SELECTED);
        } else {
            for &row in &selected_rows {
                item_state(pane.list, row, LVIS_SELECTED, LVIS_SELECTED);
            }
        }
        if total > 0 {
            let focus = reveal_row
                .or(focused_row)
                .or_else(|| selected_rows.first().copied())
                .or(top_row)
                .unwrap_or(0);
            item_state(pane.list, focus, LVIS_FOCUSED, LVIS_FOCUSED);
            if reveal_row.is_some() {
                send(pane.list, LVM_ENSUREVISIBLE, focus, 0);
            } else if keep_viewport {
                let top = top_row.unwrap_or_else(|| fallback_top.min(total - 1));
                scroll_to(pane.list, top);
            } else {
                // Show the rows around an item that isn't on the first page.
                let page = send(pane.list, LVM_GETCOUNTPERPAGE, 0, 0).max(0) as usize;
                let top = if focus < page { 0 } else { focus - page / 2 };
                scroll_to(pane.list, top);
                send(pane.list, LVM_ENSUREVISIBLE, focus, 0);
            }
        }
        self.changing_rows.set(false);
        self.refresh_selection_summary(index);
        unsafe {
            let _ = InvalidateRect(Some(pane.list), None, false);
        }
        self.status_changed();
        self.update_quick_view_navigation();
    }
    fn start_transfer(&self, action: Transfer) {
        let index = self.active.get();
        let pane = &self.panes[index];
        if !self.can_queue_transfer() || !pane.listing.borrow().ready() {
            return;
        }
        let destination = {
            let target = self.panes[1 - index].listing.borrow();
            if !target.complete || target.error.is_some() || target.archive.is_some() {
                return;
            }
            target.path.clone()
        };
        if pane.listing.borrow().archive.is_some() {
            if matches!(action, Transfer::Copy) {
                self.extract_selection(index, destination);
            }
            return;
        }
        let (folder, sources) = {
            let listing = pane.listing.borrow();
            let sources = pane
                .selection()
                .filter_map(|row| listing.rows.get(row))
                .map(crate::transfer::Requested::selected)
                .collect::<Vec<_>>();
            (listing.path.clone(), sources)
        };
        if sources.is_empty() || folder == destination {
            return;
        }
        let text = format!(
            "{} {} to\n{}?",
            action.verb(),
            selection_label(sources.len()),
            destination.display()
        );
        if message(
            self.window,
            "Between panes",
            &text,
            MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDOK
        {
            self.enqueue_transfer(crate::transfer::Request::direct(
                action,
                [folder, destination],
                sources,
            ));
        }
        self.focus_list(index);
    }

    fn rename(&self) {
        let index = self.active.get();
        let pane = &self.panes[index];
        if self.operation_active.get() || !pane.listing.borrow().disk_ready() || pane.count() != 1 {
            return;
        }
        let Some((source, directory)) = pane
            .selection()
            .next()
            .and_then(|row| pane.item(row as isize))
        else {
            return;
        };
        let Some(original) = source.file_name() else {
            return;
        };
        let name = prompt::name(
            self.window,
            self.font.get(),
            w!("Rename"),
            original,
            inline_rename::stem_length(&source, directory),
        );
        self.focus_list(index);
        if let Some(name) = name
            && name != original
        {
            self.submit_rename(source, name);
        }
    }

    fn submit_rename(&self, source: PathBuf, name: OsString) {
        let (Some(folder), Some(original)) = (source.parent(), source.file_name()) else {
            return;
        };
        let mut changes = Changes::folder(folder.to_owned());
        changes.rename = Some((wide(original), wide(&name)));
        self.submit(Operation::Rename { source, name }, changes);
    }

    fn create_folder(&self) {
        let index = self.active.get();
        let pane = &self.panes[index];
        let (folder, location, epoch) = {
            let listing = pane.listing.borrow();
            if self.operation_active.get() || !listing.disk_ready() {
                return;
            }
            (
                listing.path.clone(),
                listing.location,
                listing.selection_epoch,
            )
        };
        let name = prompt::name(
            self.window,
            self.font.get(),
            w!("New folder"),
            "New folder".as_ref(),
            10,
        );
        self.focus_list(index);
        if let Some(name) = name {
            let mut changes = Changes::folder(folder.clone());
            changes.reveal = Some((index, location, epoch, wide(&name)));
            self.submit(Operation::CreateFolder(folder.join(name)), changes);
        }
    }

    fn recycle(&self) {
        let index = self.active.get();
        let pane = &self.panes[index];
        if self.operation_active.get() || !pane.listing.borrow().disk_ready() {
            return;
        }
        let (folder, sources) = pane.selected_paths();
        if sources.is_empty() {
            return;
        }
        let text = format!(
            "Send {} to the Recycle Bin?\n\n{}",
            selection_label(sources.len()),
            folder.display(),
        );
        if message(
            self.window,
            "Recycle selection",
            &text,
            MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDOK
        {
            self.submit(Operation::Recycle(sources), Changes::folder(folder));
        }
        self.focus_list(index);
    }

    fn submit(&self, operation: Operation, mut changes: Changes) {
        self.operation_active.set(true);
        let verb = operation.verb();
        *self.operation_status.borrow_mut() = format!("{verb} in progress…");
        self.status_changed();
        let sender = self.sender.clone();
        let store = self.undo_store.clone();
        let owner = self.window.0 as usize;
        if let Err(error) = thread::Builder::new()
            .name("file-operation".into())
            .spawn(move || {
                let candidate = if let Operation::Rename { source, name } = &operation {
                    let target = source.with_file_name(name);
                    crate::undo::Candidate::capture(source, &target)
                        .map(|candidate| (candidate, target))
                } else {
                    None
                };
                let result = operation.perform(owner);
                if matches!(result, Ok(false))
                    && let Some((candidate, target)) = candidate
                    && let Some(receipt) = candidate.confirm(&target)
                    && let Err(error) = store.record(crate::undo::Kind::Rename, vec![receipt])
                {
                    changes.history_error = Some(error.to_string());
                }
                if sender.send(Event::Operation(verb, changes, result)).is_ok() {
                    wake(owner);
                }
            })
        {
            self.finish_operation(
                verb,
                Changes {
                    folders: Vec::new(),
                    rename: None,
                    reveal: None,
                    history_error: None,
                },
                Err(windows::core::Error::new(E_FAIL, error.to_string())),
            );
        }
    }

    fn finish_operation(&self, verb: &str, changes: Changes, result: Result<bool>) {
        self.operation_active.set(false);
        let completed = matches!(&result, Ok(false));
        *self.operation_status.borrow_mut() = match &result {
            Ok(false) => format!("{verb} finished"),
            Ok(true) => format!("{verb} stopped"),
            Err(_) => format!("{verb} failed"),
        };
        if let Some(error) = &changes.history_error {
            *self.operation_status.borrow_mut() =
                format!("{verb} finished · Undo history could not be saved");
            message(
                self.window,
                "Could not save undo history",
                error,
                MB_OK | MB_ICONWARNING,
            );
        }
        self.forget_folder_sizes(&changes.folders);
        for index in 0..2 {
            let mut listing = self.panes[index].listing.borrow_mut();
            if !changes.folders.contains(&listing.path) {
                continue;
            }
            if completed {
                if let Some(rename) = &changes.rename {
                    add_renames(&mut listing.pending_renames, vec![rename.clone()]);
                }
                if let Some((pane, location, epoch, name)) = &changes.reveal
                    && index == *pane
                    && listing.location == *location
                {
                    listing.pending_reveal = Some((*epoch, name.clone()));
                }
            }
            drop(listing);
            self.refresh(index);
        }
        self.status_changed();
        if let Err(error) = result {
            message(
                self.window,
                &format!("{verb} failed"),
                &error.message(),
                MB_OK | MB_ICONWARNING,
            );
        }
        self.pump_transfers();
    }
    fn receive_update(&self, update: Update) {
        match self.defer_while_renaming(update) {
            Some(Update::Archive { pane, id, index }) => {
                self.finish_archive(pane, id, index.map(Arc::new))
            }
            Some(Update::Directory {
                pane,
                id,
                preview,
                entries,
                free_space,
            }) => self.receive_directory(pane, id, preview, entries, free_space),
            Some(Update::View { pane, id, rows })
                if self.panes[pane].listing.borrow().view_request == id =>
            {
                self.apply_rows(pane, rows);
            }
            Some(Update::View { .. }) | None => {}
        }
    }

    fn events(&self) {
        for update in self.take_deferred_updates() {
            self.receive_update(update);
        }
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Directory(update) => self.receive_update(update),
                Event::Watch(index, id, notice) => self.receive_watch(index, id, notice),
                Event::Operation(verb, changes, result) => {
                    self.finish_operation(verb, changes, result)
                }
                Event::TransferProgress(id, progress) => self.transfer_progress(id, progress),
                Event::TransferFinished(id, report) => self.finish_transfer(id, report),
                Event::PreviewFinished(id, preview) => self.receive_preview(id, preview),
                Event::RenameReviewed(id, plan) => self.receive_batch_review(id, plan),
                Event::RenameFinished(report) => self.finish_batch_rename(report),
                Event::HistoryLoaded(id, result) => self.receive_undo_history(id, result),
                Event::HistoryReviewed(id, checks) => self.receive_undo_review(id, checks),
                Event::UndoFinished(applied) => self.finish_undo(applied),
                Event::UpdateChecked { manual, result } => {
                    if manual {
                        self.finish_update_check(result);
                    } else {
                        self.finish_automatic_check(result);
                    }
                }
                Event::UpdateDownloaded(result) => {
                    if self.finish_update_download(result) {
                        return;
                    }
                }
                Event::FolderSize(result) => self.receive_folder_size(result),
            }
        }
    }

    fn command(&self, command: u16) {
        if self.drive_button_command(command) || self.context_menu_command(command) {
            return;
        }
        match command {
            file_menu::SETTINGS => self.show_settings(),
            file_menu::UPDATE => self.start_update_check(),
            file_menu::INSTALL_UPDATE => self.install_update(),
            file_menu::ABOUT => self.show_about(),
            COPY => self.start_transfer(Transfer::Copy),
            MOVE => self.start_transfer(Transfer::Move),
            RENAME => self.rename(),
            CREATE_FOLDER => self.create_folder(),
            RECYCLE => self.recycle(),
            COMPARE => self.compare_folders(),
            FIND_FILES => self.show_find_files(),
            QUICK_VIEW => self.show_quick_view(),
            PACK_ZIP => self.pack_selection(),
            UNPACK => self.unpack_selection(),
            EXTRACT_HERE => self.extract_here(false),
            EXTRACT_TO_FOLDER => self.extract_here(true),
            BATCH_RENAME => self.show_batch_rename(),
            CLIP_CUT => self.publish_files(true),
            CLIP_COPY => self.publish_files(false),
            CLIP_PASTE => self.paste_files(),
            OP_HISTORY => self.show_undo_history(),
            TRANSFERS => self.show_transfers(),
            REFRESH => {
                self.refresh_drives();
                self.refresh(self.active.get());
            }
            LEFT_CLEAR => self.clear_filter(0),
            RIGHT_CLEAR => self.clear_filter(1),
            LEFT_NEW_TAB => self.create_tab(0),
            RIGHT_NEW_TAB => self.create_tab(1),
            LEFT_CLOSE_TAB => self.close_tab(0),
            RIGHT_CLOSE_TAB => self.close_tab(1),
            LEFT_BACK => self.history(0, false),
            RIGHT_BACK => self.history(1, false),
            LEFT_FORWARD => self.history(0, true),
            RIGHT_FORWARD => self.history(1, true),
            PAIRS => self.pick_folder_pair(),
            BOOKMARKS => self.pick_bookmark(),
            SWAP_PANES => self.swap_panes(),
            MIRROR_PANE => self.mirror_pane(),
            SELECT_PATTERN => self.select_by_pattern(true),
            DESELECT_PATTERN => self.select_by_pattern(false),
            INVERT_SELECTION => self.invert_selection(),
            SORT_NAME..=SORT_MODIFIED => {
                let column = Column::from_index((command - SORT_NAME) as usize).unwrap();
                self.sort_by(self.active.get(), column);
            }
            SHOW_HIDDEN => self.toggle_hidden(),
            CALC_FOLDER_SIZES => self.calculate_all_folder_sizes(self.active.get()),
            CALC_SELECTED_FOLDER_SIZES => self.calculate_selected_folder_sizes(self.active.get()),
            VIEW => self.view_menu(),
            LEFT_UP => self.parent(0),
            RIGHT_UP => self.parent(1),
            SYSTEM | LIGHT | DARK => {
                self.theme.set(match command {
                    LIGHT => Theme::Light,
                    DARK => Theme::Dark,
                    _ => Theme::System,
                });
                self.apply_theme();
            }
            _ => {}
        }
    }

    fn view_menu(&self) {
        let mut button = RECT::default();
        let active = self.active.get();
        let pane = &self.panes[active];
        let (sort, ready, disk_ready) = {
            let listing = pane.listing.borrow();
            (listing.sort, listing.ready(), listing.disk_ready())
        };
        let selected = pane.count();
        unsafe {
            let enable = |id: u16, enabled: bool| {
                let flags = MF_BYCOMMAND | if enabled { MF_ENABLED } else { MF_GRAYED };
                let _ = EnableMenuItem(self.menu, u32::from(id), flags);
            };
            enable(context_menu::COPY_PATH, ready);
            enable(context_menu::OPEN_TERMINAL, disk_ready);
            enable(context_menu::OPEN_EXPLORER, disk_ready);
            enable(context_menu::PROPERTIES, disk_ready && selected <= 1);
            enable(
                PACK_ZIP,
                disk_ready && selected > 0 && self.can_queue_transfer(),
            );
            enable(
                UNPACK,
                self.can_queue_transfer() && !self.selected_archives().1.is_empty(),
            );
            enable(CALC_FOLDER_SIZES, disk_ready);
            enable(SELECT_PATTERN, ready);
            enable(DESELECT_PATTERN, ready && selected > 0);
            enable(INVERT_SELECTION, ready);
            let hidden_flag = if self.show_hidden.get() {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            let _ = CheckMenuItem(
                self.menu,
                u32::from(SHOW_HIDDEN),
                (MF_BYCOMMAND | hidden_flag).0,
            );
            let _ = CheckMenuRadioItem(
                self.menu,
                SORT_NAME as u32,
                SORT_MODIFIED as u32,
                SORT_NAME as u32 + sort.column.index() as u32,
                MF_BYCOMMAND.0,
            );
            let _ = GetWindowRect(self.view, &mut button);
            let _ = TrackPopupMenu(
                self.menu,
                TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                button.right,
                button.top,
                Some(0),
                self.window,
                None,
            );
        }
        if unsafe { GetFocus() } == self.view {
            self.focus_list(self.active.get());
        }
    }

    fn key(&self, control: HWND, key: u16) -> bool {
        let active = self.active.get();
        let pane = &self.panes[active];
        let in_edit = control == pane.path;
        let filtering = control == pane.filter;
        let in_list = control == pane.list;
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        // AltGr arrives as Ctrl+Alt and types characters such as @ on many layouts.
        if ctrl && unsafe { GetKeyState(VK_MENU.0 as i32) } < 0 {
            return false;
        }
        match VIRTUAL_KEY(key) {
            VK_TAB if ctrl => self.cycle_tab(active, shift),
            VK_TAB => self.focus_list(1 - active),
            VK_T if ctrl => self.create_tab(active),
            VK_W if ctrl => self.close_tab(active),
            VK_P if ctrl && shift => self.save_pair(),
            VK_P if ctrl => self.pick_folder_pair(),
            VK_B if ctrl && !shift => self.pick_bookmark(),
            VK_U if ctrl && !shift => self.swap_panes(),
            VK_OEM_PLUS if ctrl && !shift => self.mirror_pane(),
            VK_I if ctrl && shift && in_list => self.invert_selection(),
            VK_ADD if in_list && !ctrl && !shift => self.select_by_pattern(true),
            VK_SUBTRACT if in_list && !ctrl && !shift => self.select_by_pattern(false),
            VK_MULTIPLY if in_list && !ctrl && !shift => self.invert_selection(),
            VK_C if ctrl && shift => self.compare_folders(),
            VK_C if ctrl && in_list => self.publish_files(false),
            VK_X if ctrl && in_list && !shift => self.publish_files(true),
            VK_V if ctrl && in_list && !shift => self.paste_files(),
            VK_J if ctrl => self.show_transfers(),
            VK_M if ctrl => self.show_batch_rename(),
            VK_Z if ctrl && !shift && !in_edit && !filtering => self.show_undo_history(),
            VK_L if ctrl => unsafe {
                let _ = SetFocus(Some(pane.path));
                send(pane.path, EM_SETSEL, 0, -1);
            },
            VK_F if ctrl => unsafe {
                let _ = SetFocus(Some(pane.filter));
                send(pane.filter, EM_SETSEL, 0, -1);
            },
            VK_R if ctrl => self.command(REFRESH),
            VK_H if ctrl && !shift => self.toggle_hidden(),
            VK_D if ctrl && !shift => self.drive_menu(active),
            VK_1 if ctrl => self.sort_by(active, Column::Name),
            VK_2 if ctrl => self.sort_by(active, Column::Size),
            VK_3 if ctrl => self.sort_by(active, Column::Modified),
            VK_4 if ctrl => self.sort_by(active, Column::Extension),
            VK_A if ctrl && in_list => {
                if pane.listing.borrow().ready() {
                    item_state(pane.list, usize::MAX, LVIS_SELECTED, LVIS_SELECTED);
                }
            }
            VK_SPACE if in_list && !ctrl && !shift => {
                self.calculate_focused_folder_size(active);
                return false;
            }
            VK_BACK if in_list => self.parent(active),
            VK_F3 if in_list => self.show_quick_view(),
            VK_F5 => self.start_transfer(Transfer::Copy),
            VK_F6 => self.start_transfer(Transfer::Move),
            VK_F2 if in_list => self.rename(),
            VK_F7 => self.create_folder(),
            VK_DELETE if in_list => self.recycle(),
            VK_RETURN if in_edit => {
                let path = window_text(pane.path);
                if !path.is_empty() {
                    self.open_typed_path(active, &path);
                    self.focus_list(active);
                }
            }
            VK_ESCAPE if in_edit => {
                self.show_pane_path(active);
                self.focus_list(active);
            }
            VK_ESCAPE if filtering => self.clear_filter(active),
            VK_RETURN if filtering => self.focus_list(active),
            VK_RETURN if in_list => {
                let selected = send(
                    pane.list,
                    LVM_GETNEXTITEM,
                    usize::MAX,
                    LVNI_FOCUSED as isize,
                );
                self.open_row(active, selected);
            }
            _ => return false,
        }
        true
    }

    fn edit_colors(&self, wparam: WPARAM) -> LRESULT {
        let palette = self.palette.borrow();
        let dc = HDC(wparam.0 as _);
        unsafe {
            SetTextColor(dc, palette.text);
            SetBkColor(dc, palette.surface);
        }
        LRESULT(palette.surface_brush.0 as isize)
    }

    fn notify(&self, data: LPARAM) -> LRESULT {
        let header = unsafe { &*(data.0 as *const NMHDR) };
        if let Some(index) = self
            .panes
            .iter()
            .position(|pane| pane.tabs == header.hwndFrom)
        {
            match header.code {
                TCN_SELCHANGE => {
                    let selected = send(header.hwndFrom, TCM_GETCURSEL, 0, 0);
                    if selected >= 0 {
                        self.select_tab(index, selected as usize);
                    }
                }
                NM_SETFOCUS => self.active(index),
                _ => {}
            }
            return LRESULT(0);
        }
        let Some(index) = self
            .panes
            .iter()
            .position(|pane| pane.list == header.hwndFrom)
        else {
            return LRESULT(0);
        };
        let pane = &self.panes[index];
        match header.code {
            LVN_GETDISPINFOW => {
                let request = unsafe { &mut *(data.0 as *mut NMLVDISPINFOW) };
                let item = &mut request.item;
                let listing = pane.listing.borrow();
                if let Some(entry) = listing.rows.get(item.iItem as usize) {
                    if item.mask.contains(LVIF_STATE) && item.stateMask.0 & LVIS_CUT.0 != 0 {
                        item.state.0 &= !LVIS_CUT.0;
                        if self.row_is_cut(&listing, &entry.name) {
                            item.state.0 |= LVIS_CUT.0;
                        }
                    }
                    if item.mask.contains(LVIF_IMAGE) {
                        item.iImage = self
                            .icons
                            .as_ref()
                            .map_or(-1, |icons| icons.for_entry(&entry.name, entry.directory));
                    }
                    if item.mask.contains(LVIF_TEXT) {
                        let column = Column::from_index(item.iSubItem as usize).unwrap_or_default();
                        if column == Column::Name {
                            copy_text(item, &entry.name);
                        } else if column == Column::Size && entry.directory {
                            if let Some(size) = listing.folder_sizes.get(&entry.name) {
                                copy_text(item, &wide(format_column_size(size.bytes)));
                            } else if listing.sizing_folders.contains(&entry.name) {
                                copy_text(item, &wide("…"));
                            } else {
                                copy_text(item, &[0]);
                            }
                        } else {
                            copy_text(item, &wide(entry.detail(column)));
                        }
                    }
                } else if item.mask.contains(LVIF_TEXT) {
                    copy_text(item, &[0]);
                }
            }
            LVN_ODFINDITEMW => {
                let info = unsafe { &*(data.0 as *const NMLVFINDITEMW) };
                if info.lvfi.psz.is_null() || !info.lvfi.flags.contains(LVFI_STRING) {
                    return LRESULT(-1);
                }
                let query = unsafe { info.lvfi.psz.as_wide() };
                let listing = pane.listing.borrow();
                let start = (info.iStart.max(0) as usize).min(listing.rows.len());
                let result = (start..listing.rows.len()).chain(0..start).find(|&index| {
                    let name = &listing.rows.get(index).unwrap().name;
                    name.len() > query.len()
                        && unsafe { CompareStringOrdinal(&name[..query.len()], query, true) }
                            == CSTR_EQUAL
                });
                return LRESULT(result.map_or(-1, |index| index as isize));
            }
            NM_CUSTOMDRAW => {
                let draw = unsafe { &mut *(data.0 as *mut NMLVCUSTOMDRAW) };
                return match draw.nmcd.dwDrawStage {
                    CDDS_PREPAINT => LRESULT(CDRF_NOTIFYITEMDRAW as isize),
                    CDDS_ITEMPREPAINT => {
                        let palette = self.palette.borrow();
                        if !palette.contrast
                            && pane
                                .listing
                                .borrow()
                                .rows
                                .get(draw.nmcd.dwItemSpec)
                                .is_some_and(Entry::is_hidden)
                        {
                            draw.clrText = palette.muted;
                        }
                        LRESULT(CDRF_DODEFAULT as isize)
                    }
                    _ => LRESULT(CDRF_DODEFAULT as isize),
                };
            }
            NM_SETFOCUS => self.active(index),
            LVN_BEGINDRAG => self.start_file_drag(index),
            LVN_BEGINLABELEDITW => {
                let info = unsafe { &*(data.0 as *const NMLVDISPINFOW) };
                let allowed = self.begin_inline_rename(index, info.item.iItem as usize);
                return LRESULT(isize::from(!allowed));
            }
            LVN_ENDLABELEDITW => {
                let text = unsafe { (*(data.0 as *const NMLVDISPINFOW)).item.pszText };
                let name =
                    (!text.is_null()).then(|| OsString::from_wide(unsafe { text.as_wide() }));
                self.end_inline_rename(name);
            }
            LVN_COLUMNCLICK => {
                let click = unsafe { &*(data.0 as *const NMLISTVIEW) };
                if let Some(column) = Column::from_index(click.iSubItem as usize) {
                    self.sort_by(index, column);
                }
            }
            NM_DBLCLK => {
                let info = unsafe { &*(data.0 as *const NMITEMACTIVATE) };
                self.open_row(index, info.iItem as isize);
            }
            LVN_ITEMCHANGED | LVN_ODSTATECHANGED if !self.changing_rows.get() => {
                let mut listing = pane.listing.borrow_mut();
                listing.selection_epoch = listing.selection_epoch.wrapping_add(1);
                listing.restore = None;
                drop(listing);
                self.refresh_selection_summary(index);
                self.status_changed()
            }
            LVN_BEGINSCROLL if !self.changing_rows.get() => {
                pane.listing.borrow_mut().restore = None;
            }
            _ => {}
        }
        LRESULT(0)
    }

    fn select_by_pattern(&self, select: bool) {
        let active = self.active.get();
        let pane = &self.panes[active];
        if !pane.listing.borrow().ready() {
            return;
        }
        let initial = self.last_select_pattern.borrow().clone();
        let title = if select {
            w!("Select by pattern")
        } else {
            w!("Deselect by pattern")
        };
        let entered = prompt::pattern(self.window, self.font.get(), title, &initial);
        self.focus_list(active);
        let Some(entered) = entered else {
            return;
        };
        *self.last_select_pattern.borrow_mut() = entered.clone();
        let units: Vec<u16> = entered.encode_wide().collect();
        let query = crate::find::Query::new(units);
        let state = if select {
            LVIS_SELECTED
        } else {
            LIST_VIEW_ITEM_STATE_FLAGS(0)
        };
        let matched = {
            let listing = pane.listing.borrow();
            let mut count = 0_usize;
            self.changing_rows.set(true);
            for (row, entry) in listing.rows.iter().enumerate() {
                if query.matches(&entry.name[..entry.name.len() - 1]) {
                    item_state(pane.list, row, state, LVIS_SELECTED);
                    count += 1;
                }
            }
            self.changing_rows.set(false);
            count
        };
        {
            let mut listing = pane.listing.borrow_mut();
            listing.selection_epoch = listing.selection_epoch.wrapping_add(1);
            listing.restore = None;
        }
        self.refresh_selection_summary(active);
        let pattern_text = entered.to_string_lossy();
        *self.operation_status.borrow_mut() = if matched == 0 {
            format!("No items matched “{pattern_text}”")
        } else {
            let verb = if select { "Selected" } else { "Deselected" };
            let noun = if matched == 1 { "item" } else { "items" };
            format!(
                "{verb} {} {noun} matching “{pattern_text}”",
                grouped(matched as u64)
            )
        };
        self.status_changed();
    }

    fn invert_selection(&self) {
        let active = self.active.get();
        let pane = &self.panes[active];
        let total = {
            let listing = pane.listing.borrow();
            if !listing.ready() {
                return;
            }
            listing.rows.len()
        };
        self.changing_rows.set(true);
        for row in 0..total {
            let selected = send(pane.list, LVM_GETITEMSTATE, row, LVIS_SELECTED.0 as isize) != 0;
            let next = if selected {
                LIST_VIEW_ITEM_STATE_FLAGS(0)
            } else {
                LVIS_SELECTED
            };
            item_state(pane.list, row, next, LVIS_SELECTED);
        }
        self.changing_rows.set(false);
        {
            let mut listing = pane.listing.borrow_mut();
            listing.selection_epoch = listing.selection_epoch.wrapping_add(1);
            listing.restore = None;
        }
        self.refresh_selection_summary(active);
        self.status_changed();
    }

    fn save_workspace(&self) -> Result<()> {
        if self.persist {
            self.capture_tab(0);
            self.capture_tab(1);
            let settings = Workspace {
                panes: std::array::from_fn(|index| {
                    self.panes[index].navigation.borrow().snapshot()
                }),
                pairs: self.saved_pairs.borrow().clone(),
                bookmarks: self.saved_bookmarks.borrow().clone(),
                theme: self.theme.get(),
                show_hidden: self.show_hidden.get(),
                split: self.split.get(),
                active_pane: self.active.get(),
                window: placement::Placement::capture(self.window),
                persist: true,
            };
            settings.save()?;
        }
        Ok(())
    }

    fn alt_key(&self, key: VIRTUAL_KEY) -> bool {
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        if ctrl {
            return false;
        }
        match key {
            VK_V if !shift => self.view_menu(),
            VK_LEFT if !shift => self.history(self.active.get(), false),
            VK_RIGHT if !shift => self.history(self.active.get(), true),
            VK_F5 if !shift => self.pack_selection(),
            VK_F7 if !shift => self.show_find_files(),
            VK_F9 if !shift => self.unpack_selection(),
            VK_T if !shift => self.open_in_terminal(),
            VK_C if shift => self.copy_selected_paths(),
            VK_RETURN if !shift => {
                let pane = &self.panes[self.active.get()];
                if unsafe { GetFocus() } == pane.list {
                    self.show_properties();
                } else {
                    return false;
                }
            }
            VK_RETURN if shift => {
                let pane = &self.panes[self.active.get()];
                if unsafe { GetFocus() } == pane.list {
                    self.calculate_all_folder_sizes(self.active.get());
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }
}

fn folded(name: &[u16]) -> String {
    String::from_utf16_lossy(name).to_lowercase()
}

/// The name inside `folder` that leads to `path`, ignoring case.
fn child_toward(folder: &Path, path: &Path) -> Option<String> {
    let fold =
        |part: std::path::Component| folded(&part.as_os_str().encode_wide().collect::<Vec<_>>());
    let mut parts = path.components().map(fold);
    folder
        .components()
        .map(fold)
        .all(|part| parts.next() == Some(part))
        .then(|| parts.next())?
}

fn add_renames(renames: &mut Vec<Rename>, incoming: Vec<Rename>) {
    if renames.len() + incoming.len() > 128 {
        renames.clear();
    } else {
        renames.extend(incoming);
    }
}

fn selection_label(count: usize) -> String {
    if count == 1 {
        "1 selected item".to_owned()
    } else {
        format!("{} selected items", grouped(count as u64))
    }
}

fn renamed<'a>(mut name: &'a [u16], pairs: &'a [Rename]) -> &'a [u16] {
    for (previous, next) in pairs {
        if name == previous {
            name = next;
        }
    }
    name
}

fn scroll_to(list: HWND, row: usize) {
    let current = send(list, LVM_GETTOPINDEX, 0, 0);
    let mut rect = RECT {
        left: LVIR_BOUNDS as i32,
        ..Default::default()
    };
    if send(
        list,
        LVM_GETITEMRECT,
        current.max(0) as usize,
        (&mut rect as *mut RECT) as isize,
    ) != 0
    {
        let distance = (row as isize - current) * (rect.bottom - rect.top) as isize;
        send(list, LVM_SCROLL, 0, distance);
    }
}

fn parent_of(path: &Path) -> Option<PathBuf> {
    path.parent()
        .filter(|parent| parent.has_root())
        .map(Path::to_path_buf)
}

fn send(window: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(window, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))).0 }
}

fn item_state(
    window: HWND,
    index: usize,
    state: LIST_VIEW_ITEM_STATE_FLAGS,
    mask: LIST_VIEW_ITEM_STATE_FLAGS,
) {
    let item = LVITEMW {
        state,
        stateMask: mask,
        ..Default::default()
    };
    send(
        window,
        LVM_SETITEMSTATE,
        index,
        (&item as *const LVITEMW) as isize,
    );
}

fn copy_text(item: &LVITEMW, text: &[u16]) {
    if item.pszText.is_null() || item.cchTextMax <= 0 {
        return;
    }
    let length = (item.cchTextMax as usize - 1).min(text.len() - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), item.pszText.as_ptr(), length);
        *item.pszText.as_ptr().add(length) = 0;
    }
}

fn wake(owner: usize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(owner as _)), WAKE, WPARAM(0), LPARAM(0));
    }
}

fn window_text(window: HWND) -> OsString {
    unsafe {
        let mut text = vec![0; GetWindowTextLengthW(window) as usize + 1];
        let length = GetWindowTextW(window, &mut text) as usize;
        OsString::from_wide(&text[..length])
    }
}

fn show_path(control: HWND, path: &Path) {
    let text = wide(path);
    let end = text.len() - 1;
    unsafe {
        let _ = SetWindowTextW(control, PCWSTR(text.as_ptr()));
    }
    send(control, EM_SETSEL, end, end as isize);
    send(control, EM_SCROLLCARET, 0, 0);
}

fn point(data: LPARAM) -> POINT {
    POINT {
        x: data.0 as i16 as i32,
        y: (data.0 >> 16) as i16 as i32,
    }
}

unsafe extern "system" fn control_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        let app = || (GetWindowLongPtrW(HWND(data as _), GWLP_USERDATA) as *const App).as_ref();
        match msg {
            WM_NOTIFY => {
                let header = &*(lparam.0 as *const NMHDR);
                if header.code == NM_CUSTOMDRAW
                    && header.hwndFrom.0 as isize == send(window, LVM_GETHEADER, 0, 0)
                    && let Some(app) = app()
                {
                    return app.draw_header(window, &*(lparam.0 as *const NMCUSTOMDRAW));
                }
            }
            WM_LBUTTONDOWN => {
                if let Some(app) = app() {
                    app.list_clicked(window);
                }
            }
            WM_CTLCOLOREDIT => {
                if let Some(app) = app() {
                    return app.edit_colors(wparam);
                }
            }
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => {
                if let Some(app) = app()
                    && app.right_button_down(window, point(lparam))
                {
                    return LRESULT(0);
                }
            }
            WM_MOUSEMOVE => {
                if let Some(app) = app()
                    && app.right_mouse_move(window, point(lparam))
                {
                    return LRESULT(0);
                }
            }
            WM_RBUTTONUP => {
                if let Some(app) = app()
                    && app.right_button_up(window)
                {
                    return LRESULT(0);
                }
            }
            WM_CAPTURECHANGED | WM_CANCELMODE => {
                if let Some(app) = app() {
                    app.cancel_right_drag(window);
                }
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(window, Some(control_proc), id);
            }
            _ => {}
        }
        DefSubclassProc(window, msg, wparam, lparam)
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let app = (GetWindowLongPtrW(window, GWLP_USERDATA) as *const App).as_ref();
        if let Some(app) = app {
            match msg {
                WAKE => {
                    app.events();
                    return LRESULT(0);
                }
                FIND_WAKE => {
                    app.receive_find_update(wparam.0);
                    return LRESULT(0);
                }
                RENAME_ENTERED => {
                    app.finish_inline_rename();
                    return LRESULT(0);
                }
                WM_NOTIFY => return app.notify(lparam),
                WM_CONTEXTMENU if app.show_list_context_menu(HWND(wparam.0 as _), lparam) => {
                    return LRESULT(0);
                }
                WM_CLIPBOARDUPDATE => {
                    app.clipboard_changed();
                    return LRESULT(0);
                }
                WM_COMMAND => {
                    let id = wparam.0 as u16;
                    let code = (wparam.0 >> 16) as u16;
                    if code == EN_SETFOCUS as u16 && (131..=132).contains(&id) {
                        app.active((id - 131) as usize);
                    } else if code == EN_SETFOCUS as u16
                        && (LEFT_FILTER..=RIGHT_FILTER).contains(&id)
                    {
                        app.active((id - LEFT_FILTER) as usize);
                    } else if code == EN_CHANGE as u16 && (LEFT_FILTER..=RIGHT_FILTER).contains(&id)
                    {
                        app.filter_changed((id - LEFT_FILTER) as usize);
                    } else if code == 0 {
                        app.command(id);
                    }
                    return LRESULT(0);
                }
                WM_PAINT => {
                    app.paint();
                    return LRESULT(0);
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_DRAWITEM => {
                    let item = &*(lparam.0 as *const DRAWITEMSTRUCT);
                    if item.CtlType == ODT_MENU {
                        if app.draw_file_menu(item) {
                            return LRESULT(1);
                        }
                        app.shell_menu.borrow().message(msg, wparam, lparam);
                        return LRESULT(1);
                    } else {
                        app.draw_button(item, app.font.get(), false);
                        return LRESULT(1);
                    }
                }
                WM_MEASUREITEM => {
                    let item = &mut *(lparam.0 as *mut MEASUREITEMSTRUCT);
                    if item.CtlType == ODT_MENU {
                        if !app.measure_file_menu(item) {
                            app.shell_menu.borrow().message(msg, wparam, lparam);
                        }
                        return LRESULT(1);
                    }
                }
                WM_INITMENUPOPUP => {
                    app.shell_menu.borrow().message(msg, wparam, lparam);
                }
                WM_MENUCHAR => {
                    if let Some(result) = app.file_menu_key(wparam.0 as u16, HMENU(lparam.0 as _)) {
                        return result;
                    }
                }
                WM_CTLCOLOREDIT => return app.edit_colors(wparam),
                WM_SIZE => {
                    app.layout();
                    return LRESULT(0);
                }
                WM_DEVICECHANGE
                    if matches!(
                        wparam.0 as u32,
                        DBT_DEVNODES_CHANGED | DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE
                    ) =>
                {
                    app.refresh_drives();
                    return LRESULT(1);
                }
                WM_ACTIVATE if wparam.0 as u16 != WA_INACTIVE as u16 => app.refresh_drives(),
                WM_TIMER if (SCAN_TIMER..SCAN_TIMER + 2).contains(&wparam.0) => {
                    app.start_initial_scan(wparam.0 - SCAN_TIMER);
                    return LRESULT(0);
                }
                WM_TIMER if (REFRESH_TIMER..REFRESH_TIMER + 2).contains(&wparam.0) => {
                    app.scan_dirty_folder(wparam.0 - REFRESH_TIMER);
                    return LRESULT(0);
                }
                WM_TIMER if wparam.0 == context_menu::RIGHT_HOLD_TIMER => {
                    app.right_hold_fired();
                    return LRESULT(0);
                }
                WM_TIMER if wparam.0 == UPDATE_TIMER => {
                    app.check_automatically();
                    return LRESULT(0);
                }
                WM_TIMER if wparam.0 == UPDATE_RETRY_TIMER => {
                    app.kill_timer(UPDATE_RETRY_TIMER);
                    app.install_pending_update();
                    return LRESULT(0);
                }
                WM_THEMECHANGED | WM_SETTINGCHANGE | WM_SYSCOLORCHANGE => app.apply_theme(),
                WM_DPICHANGED => {
                    app.dpi.set((wparam.0 as u16) as u32);
                    app.update_font();
                    let size = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        window,
                        None,
                        size.left,
                        size.top,
                        size.right - size.left,
                        size.bottom - size.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    app.theme_file_menu(true);
                    app.layout();
                    return LRESULT(0);
                }
                WM_GETMINMAXINFO => {
                    let minmax = &mut *(lparam.0 as *mut MINMAXINFO);
                    minmax.ptMinTrackSize.x = app.scale(770);
                    minmax.ptMinTrackSize.y = app.scale(440);
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN if PtInRect(&app.layout.get().gutter, point(lparam)).as_bool() => {
                    app.dragging.set(true);
                    SetCapture(window);
                    return LRESULT(0);
                }
                WM_MOUSEMOVE if app.dragging.get() => {
                    let mut rect = RECT::default();
                    let _ = GetClientRect(window, &mut rect);
                    let width = rect.right - 2 * app.scale(16) - app.scale(14);
                    let split = (point(lparam).x - app.scale(16) - app.scale(7)) as f32
                        / width.max(1) as f32;
                    app.split.set(split.clamp(0.30, 0.70));
                    app.layout();
                    return LRESULT(0);
                }
                WM_LBUTTONUP if app.dragging.get() => {
                    let _ = ReleaseCapture();
                    return LRESULT(0);
                }
                WM_CAPTURECHANGED => app.dragging.set(false),
                WM_SETCURSOR if lparam.0 as u16 == HTCLIENT as u16 => {
                    let mut cursor = POINT::default();
                    let _ = GetCursorPos(&mut cursor);
                    let _ = ScreenToClient(window, &mut cursor);
                    if (app.dragging.get() || PtInRect(&app.layout.get().gutter, cursor).as_bool())
                        && let Ok(cursor) = LoadCursorW(None, IDC_SIZEWE)
                    {
                        SetCursor(Some(cursor));
                        return LRESULT(1);
                    }
                }
                WM_CLOSE if app.operation_active.get() => {
                    message(
                        window,
                        "File operation in progress",
                        "Finish or cancel the Windows file operation before closing Filehelm.",
                        MB_OK | MB_ICONINFORMATION,
                    );
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    let waiting = app.waiting_transfers();
                    if waiting != 0
                        && message(
                            window,
                            "Waiting transfers",
                            &format!(
                                "Close Filehelm and discard {} waiting transfers?",
                                grouped(waiting as u64)
                            ),
                            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
                        ) != IDYES
                    {
                        return LRESULT(0);
                    }
                    if app.operation_active.get() {
                        return LRESULT(0);
                    }
                    let _ = app.save_workspace();
                }
                // Shutdown and sign-out end the process without sending WM_CLOSE.
                WM_ENDSESSION if wparam.0 != 0 => {
                    let _ = app.save_workspace();
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                }
                WM_DESTROY => {
                    app.revoke_file_interop();
                    if let Some(service) = &app.accessibility {
                        for pane in &app.panes {
                            for (control, _) in pane.accessible_controls() {
                                let _ = service.ClearHwndProps(
                                    control,
                                    OBJID_CLIENT.0 as u32,
                                    CHILDID_SELF,
                                    &[Name_Property_GUID, PROPID_ACC_NAME],
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if msg == WM_DESTROY {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        DefWindowProcW(window, msg, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_sizes_are_dropped_only_for_folders_that_changed() -> Result<()> {
        let _apartment = shell::Apartment::enter()?;
        let window = create_window()?;
        let app = attach(window, &Workspace::default())?;
        let key = |name: &str| wide(name).into_boxed_slice();
        let folder = |name: &str, date| Entry {
            name: key(name),
            directory: true,
            size: 0,
            modified: FILETIME {
                dwLowDateTime: date,
                dwHighDateTime: 1,
            },
            attributes: 0,
        };
        let pane = &app.panes[0];
        let reset = || {
            let names = ["Docs", "Music", "Old"];
            pane.listing.replace(Listing {
                path: PathBuf::from(r"C:\Work"),
                complete: true,
                entries: Arc::new(names.map(|name| folder(name, 1)).into()),
                folder_sizes: names.map(|name| (key(name), FolderSize::default())).into(),
                ..Listing::default()
            });
        };
        let known = || {
            let listing = pane.listing.borrow();
            ["Docs", "Music", "Old"].map(|name| listing.folder_sizes.contains_key(&key(name)))
        };

        // A refresh drops folders that changed or disappeared.
        reset();
        let request = pane.listing.borrow().request;
        let entries = vec![folder("Docs", 1), folder("Music", 2)];
        app.receive_directory(0, request, false, Ok(entries), None);
        assert_eq!(known(), [true, false, false]);

        // A change deeper down drops only the folder above it.
        reset();
        app.forget_folder_sizes(&[
            PathBuf::from(r"c:\work\MUSIC\Albums\One"),
            PathBuf::from(r"C:\Work"),
            PathBuf::from(r"C:\Worker\Docs"),
            PathBuf::from(r"D:\Work\Old"),
        ]);
        assert_eq!(known(), [true, false, true]);

        // A size measured while its folder changed is not shown.
        reset();
        let measured = |name| SizeResult {
            pane: 0,
            location: pane.size_epoch.get(),
            name: key(name),
            size: FolderSize::default(),
        };
        {
            let mut listing = pane.listing.borrow_mut();
            listing.folder_sizes.clear();
            listing.sizing_folders = [key("Docs"), key("Music")].into();
        }
        app.forget_folder_sizes(&[PathBuf::from(r"C:\Work\Music\a")]);
        app.receive_folder_size(measured("Docs"));
        app.receive_folder_size(measured("Music"));
        assert_eq!(known(), [true, false, false]);
        unsafe { DestroyWindow(window)? };
        Ok(())
    }

    #[test]
    fn sorting_by_extension_keeps_the_selected_file_in_view() -> Result<()> {
        let _apartment = shell::Apartment::enter()?;
        let window = create_window()?;
        let app = attach(window, &Workspace::default())?;
        let pane = &app.panes[0];
        let file = |name: String| Entry {
            name: wide(name).into_boxed_slice(),
            directory: false,
            size: 0,
            modified: FILETIME::default(),
            attributes: 0,
        };
        let mut entries = vec![file("000.msi".into())];
        for extension in ["aaa", "zzz"] {
            entries
                .extend((0..300).map(|number| file(format!("{extension}{number:03}.{extension}"))));
        }
        entries.push(file("zzz999.msi".into()));
        let location = pane.listing.borrow().location;
        pane.listing.replace(Listing {
            path: PathBuf::from(r"C:\Work"),
            location,
            complete: true,
            ..Listing::default()
        });
        pane.listing.borrow_mut().entries = Arc::new(entries);
        app.show_hidden.set(true);
        app.request_view(0, false);
        for state in [LVIS_SELECTED, LVIS_FOCUSED] {
            item_state(pane.list, 0, state, state);
        }

        let header = HWND(send(pane.list, LVM_GETHEADER, 0, 0) as _);
        for _ in 0..2 {
            let click = NMLISTVIEW {
                hdr: NMHDR {
                    hwndFrom: pane.list,
                    idFrom: 0,
                    code: LVN_COLUMNCLICK,
                },
                iItem: -1,
                iSubItem: Column::Extension.index() as i32,
                ..Default::default()
            };
            send(window, WM_NOTIFY, 0, &raw const click as isize);
            let started = std::time::Instant::now();
            while pane.listing.borrow().projecting {
                assert!(started.elapsed() < std::time::Duration::from_secs(20));
                send(window, WAKE, 0, 0);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let selected = pane.selection().collect::<Vec<_>>();
            assert_eq!(selected.len(), 1);
            let row = selected[0];
            let listing = pane.listing.borrow();
            assert_eq!(listing.rows.get(row).unwrap().filename(), "000.msi");
            assert_eq!(row, 300);
            let focused = send(
                pane.list,
                LVM_GETNEXTITEM,
                usize::MAX,
                LVNI_FOCUSED as isize,
            );
            assert_eq!(focused, row as isize);
            // The other .msi file, sorted right below it, is in view too.
            let top = send(pane.list, LVM_GETTOPINDEX, 0, 0) as usize;
            let page = send(pane.list, LVM_GETCOUNTPERPAGE, 0, 0) as usize;
            assert!(top < row && row + 1 < top + page, "{top} {row} {page}");
        }
        assert_eq!(send(header, HDM_GETITEMCOUNT, 0, 0), 4);
        unsafe { DestroyWindow(window)? };
        Ok(())
    }

    #[test]
    fn a_reopened_tab_selects_the_same_files() -> Result<()> {
        let _apartment = shell::Apartment::enter()?;
        let window = create_window()?;
        let app = attach(window, &Workspace::default())?;
        app.show_hidden.set(true);
        let pane = &app.panes[0];
        let fill = |names: &[&str], restore| {
            let entries = names.iter().map(|name| Entry {
                name: wide(name).into_boxed_slice(),
                directory: false,
                size: 0,
                modified: FILETIME::default(),
                attributes: 0,
            });
            let entries = Arc::new(entries.collect());
            pane.listing.replace(Listing {
                path: PathBuf::from(r"C:\Work"),
                complete: true,
                entries,
                restore,
                ..Listing::default()
            });
            app.request_view(0, true);
        };
        let state = || {
            let listing = pane.listing.borrow();
            let name = |row| listing.rows.get(row).unwrap().filename();
            let focused = send(
                pane.list,
                LVM_GETNEXTITEM,
                usize::MAX,
                LVNI_FOCUSED as isize,
            );
            let selected = pane.selection().map(name).collect::<Vec<_>>();
            (selected, name(focused as usize))
        };
        fill(&["a", "b", "c", "d", "e"], None);
        for row in [1, 2, 4] {
            item_state(pane.list, row, LVIS_SELECTED, LVIS_SELECTED);
        }
        item_state(pane.list, 2, LVIS_FOCUSED, LVIS_FOCUSED);
        app.capture_tab(0);
        let saved = pane.navigation.borrow().current().location.anchors.clone();

        // "b" is gone and "bc" is new since the folder was last open.
        fill(&["a", "bc", "c", "d", "e"], Some(saved));
        assert_eq!(state(), (vec!["c".into(), "e".into()], "c".into()));
        unsafe { DestroyWindow(window)? };
        Ok(())
    }

    #[test]
    fn altgr_characters_do_not_trigger_ctrl_shortcuts() -> Result<()> {
        let _apartment = shell::Apartment::enter()?;
        let window = create_window()?;
        let app = attach(window, &Workspace::default())?;
        let filter = app.panes[0].filter;
        let column = || app.panes[0].listing.borrow().sort.column.index();
        let mut keys = [0_u8; 256];
        keys[VK_CONTROL.0 as usize] = 0x80;
        keys[VK_MENU.0 as usize] = 0x80;
        unsafe { SetKeyboardState(&keys)? };
        for key in [VK_2, VK_3, VK_4, VK_M] {
            assert!(!app.key(filter, key.0));
        }
        assert_eq!(column(), Column::Name.index());
        keys[VK_MENU.0 as usize] = 0;
        unsafe { SetKeyboardState(&keys)? };
        assert!(app.key(filter, VK_2.0));
        assert_eq!(column(), Column::Size.index());
        assert!(app.key(filter, VK_4.0));
        assert_eq!(column(), Column::Extension.index());
        unsafe {
            SetKeyboardState(&[0; 256])?;
            DestroyWindow(window)?;
        }
        Ok(())
    }

    #[test]
    fn dpi_notification_resizes_the_native_controls() -> Result<()> {
        let _apartment = shell::Apartment::enter()?;
        let window = create_window()?;
        let app = attach(window, &Workspace::default())?;
        app.set_drive_mask((1 << 26) - 1);
        for dpi in [96, 120, 144, 192] {
            let size = RECT {
                left: 40,
                top: 40,
                right: 40 + 800 * dpi / 96,
                bottom: 40 + 560 * dpi / 96,
            };
            for split in [0.30, 0.50, 0.70] {
                app.split.set(split);
                let mut lists = [RECT::default(); 2];
                unsafe {
                    SendMessageW(
                        window,
                        WM_DPICHANGED,
                        Some(WPARAM((dpi | (dpi << 16)) as usize)),
                        Some(LPARAM((&size as *const RECT) as isize)),
                    );
                    for (index, (pane, list)) in app.panes.iter().zip(&mut lists).enumerate() {
                        let mut path = RECT::default();
                        let mut tabs = RECT::default();
                        let mut more = RECT::default();
                        GetWindowRect(pane.path, &mut path)?;
                        GetWindowRect(pane.list, list)?;
                        GetWindowRect(pane.tabs, &mut tabs)?;
                        let overflow = GetDlgItem(
                            Some(window),
                            i32::from(drives::MORE_DRIVES) + index as i32,
                        )?;
                        GetWindowRect(overflow, &mut more)?;
                        assert!(GetWindowLongW(overflow, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0);
                        assert!(more.top >= tabs.bottom && more.bottom < path.top);
                        assert!(more.left >= list.left && more.right <= list.right + 1);
                        assert_eq!(path.bottom - path.top, 20 * dpi / 96);
                        assert!(path.right - path.left >= 60 * dpi / 96);
                        let widths = Column::ALL.map(|column| {
                            send(pane.list, LVM_GETCOLUMNWIDTH, column.index(), 0) as i32
                        });
                        assert!(widths.iter().all(|width| *width > 0));
                        assert!(widths.iter().sum::<i32>() <= list.right - list.left);
                    }
                }
                assert_eq!(app.dpi.get(), dpi as u32);
                assert!(lists[0].right < lists[1].left);
                assert_eq!(lists[0].top, lists[1].top);
                let mut client = RECT::default();
                unsafe { GetClientRect(window, &mut client)? };
                let expected_height = client.bottom
                    - app.scale(12)
                    - app.scale(59)
                    - app.scale(166)
                    - app.scale(drives::DRIVE_ROW_HEIGHT);
                assert!(expected_height > 0);
                for list in lists {
                    assert_eq!(list.bottom - list.top, expected_height);
                }
            }
        }
        app.set_drive_mask(1 << 2);
        for index in 0..2 {
            let overflow =
                unsafe { GetDlgItem(Some(window), i32::from(drives::MORE_DRIVES) + index)? };
            assert_eq!(
                unsafe { GetWindowLongW(overflow, GWL_STYLE) } as u32 & WS_VISIBLE.0,
                0
            );
        }
        unsafe { DestroyWindow(window)? };
        Ok(())
    }
}
