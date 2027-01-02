use super::*;

use navigation::{Bookmark, MAX_BOOKMARKS, MAX_PAIRS, MAX_TABS, SELECTION_LIMIT, SavedPair, Tab};
use placement::Placement;

const KEY: PCWSTR = w!("Software\\DualPane");
const VALUE: PCWSTR = w!("Workspace");

pub struct Workspace {
    pub panes: [Tabs; 2],
    pub pairs: Vec<SavedPair>,
    pub bookmarks: Vec<Bookmark>,
    pub split: f32,
    pub theme: Theme,
    pub show_hidden: bool,
    pub active_pane: usize,
    pub window: Option<Placement>,
    pub persist: bool,
}

impl Default for Workspace {
    fn default() -> Self {
        let current = std::env::current_dir().unwrap_or_else(|_| PathBuf::from(r"C:\"));
        let home = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| current.clone());
        Self {
            panes: [home, current].map(|path| Tabs::single(path, Sort::default())),
            pairs: Vec::new(),
            bookmarks: Vec::new(),
            split: 0.5,
            theme: Theme::System,
            show_hidden: false,
            active_pane: 0,
            window: None,
            persist: true,
        }
    }
}

impl Workspace {
    pub fn startup() -> Self {
        let mut paths = Vec::new();
        let mut persist = true;
        let mut options = true;
        for arg in std::env::args_os().skip(1) {
            if options && arg == "--" {
                options = false;
            } else if options && arg == "--no-workspace" {
                persist = false;
            } else {
                paths.push(PathBuf::from(arg));
            }
        }
        let mut workspace = if persist {
            Self::load().unwrap_or_default()
        } else {
            Self::default()
        };
        workspace.persist = persist;
        for (pane, override_path) in workspace.panes.iter_mut().zip(paths) {
            if let Ok(path) = std::path::absolute(override_path) {
                pane.current_mut().location = Location::new(path);
            }
        }
        workspace
    }

    fn load() -> Option<Self> {
        let mut size = 0;
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                VALUE,
                RRF_RT_REG_MULTI_SZ,
                None,
                None,
                Some(&mut size),
            )
            .ok()
            .ok()?;
        }
        if size == 0 || size > 16 * 1024 * 1024 || size % 2 != 0 {
            return None;
        }
        let mut data = vec![0_u16; size as usize / 2];
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                VALUE,
                RRF_RT_REG_MULTI_SZ,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
            .ok()
            .ok()?;
        }
        Self::decode(&data[..size as usize / 2])
    }

    pub fn save(&self) -> Result<()> {
        let data = self.encode();
        let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), data.len() * 2) };
        let mut key = HKEY::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                KEY,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
            .ok()?;
            let result = RegSetValueExW(key, VALUE, None, REG_MULTI_SZ, Some(bytes)).ok();
            let _ = RegCloseKey(key);
            result
        }
    }

    fn encode(&self) -> Vec<u16> {
        let theme = match self.theme {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        };
        let mut data = wide("v6");
        data.extend(wide(theme));
        data.extend(wide(self.split.to_string()));
        // REG_MULTI_SZ uses an empty string as its terminator. Prefix each
        // record field so empty filters and missing row anchors round trip.
        let mut write = |field: &[u16]| {
            data.push(b'+' as u16);
            data.extend_from_slice(field);
            data.push(0);
        };
        // The active tabs always keep their selections. The others share what is left.
        let mut background = SELECTION_LIMIT;
        for pane in &self.panes {
            write(&digits(pane.items.len()));
            write(&digits(pane.active));
            for (index, tab) in pane.items.iter().enumerate() {
                write(&digits(encode_sort(tab.sort)));
                let place = &tab.location;
                write(&units(&place.path));
                let archive = place.archive.as_ref().map(|folder| format!("z{folder}"));
                write(&archive.as_ref().map_or_else(Vec::new, units));
                write(&place.query);
                write(&digits(place.anchors.top_index));
                write(&place.anchors.top);
                write(&place.anchors.focused);
                let selected = &place.anchors.selected;
                if index == pane.active {
                    write(selected);
                } else if let Some(left) = background.checked_sub(selected.len()) {
                    background = left;
                    write(selected);
                } else {
                    write(&[]);
                }
            }
        }
        write(&digits(self.pairs.len()));
        for pair in &self.pairs {
            write(&units(&pair.name));
            for folder in &pair.paths {
                write(&units(folder));
            }
        }
        write(&digits(usize::from(self.show_hidden)));
        write(&digits(self.bookmarks.len()));
        for bookmark in &self.bookmarks {
            write(&units(&bookmark.name));
            write(&units(&bookmark.path));
        }
        write(&digits(self.active_pane));
        write(&units(
            self.window.map(Placement::encode).unwrap_or_default(),
        ));
        data.push(0);
        data
    }

    fn decode(data: &[u16]) -> Option<Self> {
        let mut parts = data.split(|&unit| unit == 0);
        let version = String::from_utf16(parts.next()?).ok()?;
        let theme = match String::from_utf16(parts.next()?).ok()?.as_str() {
            "system" => Theme::System,
            "light" => Theme::Light,
            "dark" => Theme::Dark,
            _ => return None,
        };
        let split = String::from_utf16(parts.next()?)
            .ok()?
            .parse::<f32>()
            .ok()?;
        if !split.is_finite() {
            return None;
        }
        let (panes, pairs, bookmarks, show_hidden, active_pane, window) = match version.as_str() {
            "v1" => {
                let left = decode_sort(parts.next()?)?;
                let right = decode_sort(parts.next()?)?;
                (
                    [
                        Tabs::single(folder(parts.next()?)?, left),
                        Tabs::single(folder(parts.next()?)?, right),
                    ],
                    Vec::new(),
                    Vec::new(),
                    false,
                    0,
                    None,
                )
            }
            "v2" | "v3" | "v4" | "v5" | "v6" => {
                let mut read = || parts.next()?.strip_prefix(&[b'+' as u16]);
                let archive = version != "v2";
                let panes = [
                    decode_tabs(&mut read, archive)?,
                    decode_tabs(&mut read, archive)?,
                ];
                let count = number(read()?)?;
                if count > MAX_PAIRS {
                    return None;
                }
                let mut pairs = Vec::with_capacity(count);
                for _ in 0..count {
                    let name = read()?;
                    if name.is_empty() || name.len() > 255 {
                        return None;
                    }
                    pairs.push(SavedPair {
                        name: OsString::from_wide(name),
                        paths: [folder(read()?)?, folder(read()?)?],
                    });
                }
                let show_hidden = if matches!(version.as_str(), "v4" | "v5" | "v6") {
                    match number(read()?)? {
                        0 => false,
                        1 => true,
                        _ => return None,
                    }
                } else {
                    false
                };
                let bookmarks = if matches!(version.as_str(), "v5" | "v6") {
                    let count = number(read()?)?;
                    if count > MAX_BOOKMARKS {
                        return None;
                    }
                    let mut bookmarks = Vec::with_capacity(count);
                    for _ in 0..count {
                        let name = read()?;
                        if name.is_empty() || name.len() > 255 {
                            return None;
                        }
                        bookmarks.push(Bookmark {
                            name: OsString::from_wide(name),
                            path: folder(read()?)?,
                        });
                    }
                    bookmarks
                } else {
                    Vec::new()
                };
                let (active_pane, window) = if version == "v6" {
                    let active = number(read()?)?;
                    if active > 1 {
                        return None;
                    }
                    // A damaged position shouldn't cost the rest of the workspace.
                    let window = String::from_utf16(read()?).ok()?;
                    (active, Placement::decode(&window))
                } else {
                    (0, None)
                };
                (panes, pairs, bookmarks, show_hidden, active_pane, window)
            }
            _ => return None,
        };
        Some(Self {
            panes,
            pairs,
            bookmarks,
            split: split.clamp(0.30, 0.70),
            theme,
            show_hidden,
            active_pane,
            window,
            persist: true,
        })
    }
}

fn units(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().collect()
}

fn digits(value: usize) -> Vec<u16> {
    value.to_string().encode_utf16().collect()
}

fn number(value: &[u16]) -> Option<usize> {
    String::from_utf16(value).ok()?.parse().ok()
}

fn folder(value: &[u16]) -> Option<PathBuf> {
    let path = PathBuf::from(OsString::from_wide(value));
    (value.len() <= 32767 && path.is_absolute()).then_some(path)
}

/// Saved column numbers are positions in this list. Add new columns at the end.
const SAVED_COLUMNS: [Column; 4] = [
    Column::Name,
    Column::Size,
    Column::Modified,
    Column::Extension,
];

fn encode_sort(sort: Sort) -> usize {
    let column = SAVED_COLUMNS
        .iter()
        .position(|&column| column == sort.column)
        .unwrap_or_default();
    column * 2 + usize::from(sort.descending)
}

fn decode_sort(value: &[u16]) -> Option<Sort> {
    let code = number(value)?;
    Some(Sort {
        column: *SAVED_COLUMNS.get(code / 2)?,
        descending: !code.is_multiple_of(2),
    })
}

fn decode_tabs<'a>(read: &mut impl FnMut() -> Option<&'a [u16]>, archive: bool) -> Option<Tabs> {
    let count = number(read()?)?;
    let active = number(read()?)?;
    if count > MAX_TABS || active >= count {
        return None;
    }
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        let sort = decode_sort(read()?)?;
        let path = folder(read()?)?;
        let mut archive_folder = None;
        if archive {
            let field = read()?;
            if !field.is_empty() {
                let folder = String::from_utf16(field.strip_prefix(&[b'z' as u16])?).ok()?;
                if !crate::archive::valid_folder(&folder) {
                    return None;
                }
                archive_folder = Some(Arc::from(folder));
            }
        }
        let query = read()?;
        let top_index = number(read()?)?;
        let [top, focused, selected] = [read()?, read()?, read()?];
        if [query, top, focused]
            .into_iter()
            .any(|field| field.len() > 255)
            || selected.len() > SELECTION_LIMIT
        {
            return None;
        }
        let anchors = Anchors {
            top_index,
            top: top.to_vec(),
            focused: focused.to_vec(),
            selected: selected.to_vec(),
        };
        items.push(Tab::new(
            Location {
                path,
                archive: archive_folder,
                query: query.to_vec(),
                anchors,
            },
            sort,
        ));
    }
    Some(Tabs { items, active })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_milestone_two_workspace_to_one_tab_per_pane() {
        let old = [
            "v1",
            "dark",
            "0.615",
            "0",
            "5",
            r"C:\År",
            r"\\server\share\日本語",
        ];
        let data = old
            .into_iter()
            .flat_map(wide)
            .chain([0])
            .collect::<Vec<_>>();
        let saved = Workspace::decode(&data).unwrap();
        assert_eq!(saved.panes[0].current().location.path, Path::new(r"C:\År"));
        assert_eq!(
            saved.panes[1].current().location.path,
            Path::new(r"\\server\share\日本語")
        );
        assert!(saved.panes[1].current().sort.descending);
        assert_eq!(saved.split, 0.615);
        assert!(matches!(saved.theme, Theme::Dark));
        assert!(Workspace::decode(&data[..5]).is_none());
    }

    #[test]
    fn saved_sorts_keep_their_numbers() {
        for (code, column) in [
            (0, Column::Name),
            (2, Column::Size),
            (4, Column::Modified),
            (6, Column::Extension),
        ] {
            for descending in [false, true] {
                let code = code + usize::from(descending);
                let sort = Sort { column, descending };
                assert_eq!(encode_sort(sort), code);
                assert!(decode_sort(&digits(code)) == Some(sort));
            }
        }
        assert!(decode_sort(&digits(8)).is_none());
    }

    #[test]
    fn reads_version_two_disk_tabs() {
        let fields = [
            "v2",
            "system",
            "0.5",
            "+1",
            "+0",
            "+0",
            r"+C:\Left",
            "+",
            "+0",
            "+",
            "+",
            "+",
            "+1",
            "+0",
            "+2",
            r"+C:\Right",
            "+",
            "+0",
            "+",
            "+",
            "+",
            "+0",
            "",
        ];
        let data = fields.into_iter().flat_map(wide).collect::<Vec<_>>();
        let saved = Workspace::decode(&data).unwrap();
        assert_eq!(
            saved.panes[0].current().location.path,
            Path::new(r"C:\Left")
        );
        assert_eq!(
            saved.panes[1].current().location.path,
            Path::new(r"C:\Right")
        );
        assert!(
            saved
                .panes
                .iter()
                .all(|pane| pane.current().location.archive.is_none())
        );
    }

    #[test]
    fn restores_active_tabs_and_saved_pairs_with_unicode_and_empty_fields() {
        let mut workspace = Workspace::default();
        let folder = PathBuf::from(r"C:\År");
        workspace.panes[0] = Tabs::single(folder.clone(), Sort::default());
        assert!(workspace.panes[0].open());
        let tab = workspace.panes[0].current_mut();
        tab.location.path = PathBuf::from(r"C:\日本語.zip");
        tab.location.archive = Some(Arc::from("写真/á"));
        tab.location.query = units("æ");
        tab.location.anchors.top = units("æ.txt");
        tab.location.anchors.top_index = 8;
        workspace.pairs.push(SavedPair {
            name: OsString::from("Å → 日本語"),
            paths: [folder.clone(), PathBuf::from(r"C:\日本語")],
        });
        workspace.bookmarks.push(Bookmark {
            name: OsString::from("Work Å"),
            path: folder,
        });
        workspace.show_hidden = true;
        workspace.active_pane = 1;
        workspace.window = Placement::decode("-1200,40,-100,800,1");
        assert!(workspace.window.is_some());
        let names = (0..500).map(|n| format!("å{n}.txt")).collect::<Vec<_>>();
        let tabs = &mut workspace.panes[0].items;
        tabs[1].location.anchors.selected = units(names.join("/"));
        tabs[0].location.anchors.selected = vec![b'a' as u16; SELECTION_LIMIT + 1];
        let data = workspace.encode();
        let saved = Workspace::decode(&data).unwrap();
        assert!(saved.show_hidden);
        assert_eq!(saved.active_pane, 1);
        assert_eq!(saved.window, workspace.window);
        let selected = saved.panes[0].current().location.anchors.selected_names();
        assert!(selected.eq(names.iter().map(units)));
        // A background tab gives up a selection that doesn't fit.
        let background = &saved.panes[0].items[0].location.anchors;
        assert!(background.selected.is_empty());
        assert_eq!(saved.panes[0].items.len(), 2);
        assert_eq!(saved.panes[0].active, 1);
        assert_eq!(
            saved.panes[0].current().location.archive.as_deref(),
            Some("写真/á")
        );
        assert_eq!(saved.panes[0].current().location.query, units("æ"));
        assert_eq!(
            saved.panes[0].current().location.anchors.top,
            units("æ.txt")
        );
        assert_eq!(saved.panes[0].current().location.anchors.top_index, 8);
        assert!(saved.panes[0].items[0].location.query.is_empty());
        assert_eq!(saved.pairs[0].name, "Å → 日本語");
        assert_eq!(saved.pairs[0].paths, workspace.pairs[0].paths);
        assert_eq!(saved.bookmarks.len(), 1);
        assert_eq!(saved.bookmarks[0].name, "Work Å");
        assert_eq!(saved.bookmarks[0].path, workspace.bookmarks[0].path);
    }
}
