//! Shows the menus that WinRAR and 7-Zip add to archives in File Explorer.

use windows::{
    Win32::{
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            Registry::HKEY,
        },
        UI::Shell::{
            CMF_NORMAL, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, IContextMenu, IContextMenu2,
            IShellExtInit,
        },
    },
    core::{GUID, Interface, PCSTR},
};

use super::*;

const WINRAR: GUID = GUID::from_u128(0xb41db860_64e4_11d2_9906_e49fadc173ca);
const SEVEN_ZIP: GUID = GUID::from_u128(0x23170f69_40c1_278a_1000_000100020000);
/// Well above Filehelm's own commands.
const FIRST: u32 = 0x6000;
const RANGE: u32 = 0x400;
const CMIC_MASK_UNICODE: u32 = 0x4000;

struct Extension {
    first: u32,
    menu: IContextMenu,
}

#[derive(Default)]
pub(super) struct ShellMenu {
    extensions: Vec<Extension>,
    folder: PathBuf,
}

impl ShellMenu {
    /// Adds the items of each installed program. Programs that aren't installed add nothing.
    pub fn attach(menu: HMENU, folder: &Path, paths: &[PathBuf]) -> Self {
        let extensions = [WINRAR, SEVEN_ZIP]
            .iter()
            .zip((FIRST..).step_by(RANGE as usize))
            .filter_map(|(class, first)| extension(menu, class, first, paths).ok())
            .collect();
        Self {
            extensions,
            folder: folder.to_owned(),
        }
    }

    /// Passes on the messages that fill and draw the programs' submenus and icons.
    pub fn message(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) {
        let item = unsafe {
            match msg {
                WM_DRAWITEM => Some((*(lparam.0 as *const DRAWITEMSTRUCT)).itemID),
                WM_MEASUREITEM => Some((*(lparam.0 as *const MEASUREITEMSTRUCT)).itemID),
                _ => None,
            }
        };
        for extension in &self.extensions {
            if item.is_none_or(|id| extension.owns(id))
                && let Ok(menu) = extension.menu.cast::<IContextMenu2>()
            {
                unsafe {
                    let _ = menu.HandleMenuMsg(msg, wparam, lparam);
                }
            }
        }
    }

    /// Returns false if the command isn't from one of the programs.
    pub fn invoke(&self, window: HWND, command: u32) -> bool {
        let Some(extension) = self
            .extensions
            .iter()
            .find(|extension| extension.owns(command))
        else {
            return false;
        };
        let verb = (command - extension.first) as usize;
        let folder = wide(&self.folder);
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE,
            hwnd: window,
            lpVerb: PCSTR(verb as *const u8),
            lpVerbW: PCWSTR(verb as *const u16),
            lpDirectoryW: PCWSTR(folder.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let result = unsafe {
            extension
                .menu
                .InvokeCommand((&raw const info).cast::<CMINVOKECOMMANDINFO>())
        };
        if let Err(error) = result
            && error.code() != windows::Win32::Foundation::ERROR_CANCELLED.to_hresult()
        {
            message(
                window,
                "Could not run the command",
                &error.message(),
                MB_OK | MB_ICONWARNING,
            );
        }
        true
    }
}

impl Extension {
    fn owns(&self, id: u32) -> bool {
        (self.first..self.first + RANGE).contains(&id)
    }
}

fn extension(menu: HMENU, class: &GUID, first: u32, paths: &[PathBuf]) -> Result<Extension> {
    let data = crate::file_data::drag_data(paths)?;
    unsafe {
        let init: IShellExtInit = CoCreateInstance(class, None, CLSCTX_INPROC_SERVER)?;
        init.Initialize(None, &data, Some(HKEY::default()))?;
        let extension: IContextMenu = init.cast()?;
        let position = GetMenuItemCount(Some(menu)).max(0) as u32;
        extension
            .QueryContextMenu(menu, position, first, first + RANGE - 1, CMF_NORMAL)
            .ok()?;
        Ok(Extension {
            first,
            menu: extension,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_archivers_add_their_items_within_their_own_range() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sample.zip");
        std::fs::write(&path, b"PK\x05\x06").unwrap();
        let _apartment = shell::Apartment::enter()?;
        unsafe {
            let menu = CreatePopupMenu()?;
            let shell_menu = ShellMenu::attach(menu, root.path(), &[path]);
            let count = GetMenuItemCount(Some(menu));
            fn walk(menu: HMENU, menus: &ShellMenu) {
                for position in 0..unsafe { GetMenuItemCount(Some(menu)) } {
                    let (id, submenu) =
                        unsafe { (GetMenuItemID(menu, position), GetSubMenu(menu, position)) };
                    if !submenu.0.is_null() {
                        menus.message(WM_INITMENUPOPUP, WPARAM(submenu.0 as usize), LPARAM(0));
                        walk(submenu, menus);
                    } else if id != 0 {
                        assert!(menus.extensions.iter().any(|extension| extension.owns(id)));
                    }
                }
            }
            walk(menu, &shell_menu);
            assert_eq!(shell_menu.extensions.is_empty(), count == 0);
            assert!(!shell_menu.invoke(HWND::default(), u32::from(UNPACK)));
            DestroyMenu(menu)?;
        }
        Ok(())
    }
}
