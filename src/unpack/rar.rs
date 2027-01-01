//! Reads RAR archives with the UnRAR library. The library only decodes: it runs in its
//! test mode and hands over the data, so it never creates files or links itself.

use std::{
    collections::HashMap,
    fs::File,
    io,
    os::raw::{c_char, c_int, c_uint},
    path::{Path, PathBuf},
    ptr,
    sync::{Mutex, MutexGuard},
};

use unrar_sys as sys;
use windows::Win32::{Foundation::FILETIME, Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT};

use super::{DAMAGED, Output, PASSWORD, UNIX_KIND, UNIX_LINK, filetime};
use crate::{archive::current, directory::extended_path};

const NAME_UNITS: usize = 1024;
const LARGE_DICTIONARY: c_int = 25;
const UCM_LARGEDICT: c_uint = 5;
const UNKNOWN_SIZE: u64 = 0x7fff_ffff_7fff_ffff;
const HOST_WINDOWS: c_uint = 2;
const HARD_LINK: c_uint = 4;
const FILE_COPY: c_uint = 5;

// The library draws random numbers from here, but `unrar_sys` does not link it.
#[link(name = "advapi32")]
unsafe extern "C" {}

/// The library keeps some of its state in globals.
static LIBRARY: Mutex<()> = Mutex::new(());

// The C++ header packs these structures to one byte. The ones in `unrar_sys` are not
// packed, which puts every field after the first odd pointer in the wrong place.
#[repr(C, packed)]
struct OpenData {
    name: *const c_char,
    name_wide: *const u16,
    mode: c_uint,
    result: c_uint,
    comment: *mut c_char,
    comment_size: [c_uint; 3],
    flags: c_uint,
    callback: Option<sys::Callback>,
    user: isize,
    options: c_uint,
    comment_wide: *mut u16,
    reserved: [c_uint; 25],
}

#[repr(C, packed)]
struct HeaderData {
    archive: [c_char; NAME_UNITS],
    archive_wide: [u16; NAME_UNITS],
    name: [c_char; NAME_UNITS],
    name_wide: [u16; NAME_UNITS],
    flags: c_uint,
    packed: [c_uint; 2],
    size: [c_uint; 2],
    host: c_uint,
    crc: c_uint,
    time: c_uint,
    version: c_uint,
    method: c_uint,
    attributes: c_uint,
    comment: *mut c_char,
    comment_size: [c_uint; 3],
    dictionary: c_uint,
    hash_type: c_uint,
    hash: [c_char; 32],
    link: c_uint,
    link_name: *mut u16,
    link_size: c_uint,
    link_folder: c_uint,
    modified: [c_uint; 2],
    created: [c_uint; 2],
    accessed: [c_uint; 2],
    archive_long: *mut u16,
    archive_long_size: c_uint,
    name_long: *mut u16,
    name_long_size: c_uint,
    reserved: [c_uint; 982],
}

const _: () = assert!(size_of::<OpenData>() == 176 && size_of::<HeaderData>() == 10244);

struct State<'a, 'b> {
    output: Option<&'a mut Output<'b>>,
    check: &'a dyn Fn() -> bool,
    saving: bool,
    error: Option<io::Error>,
    missing: Option<String>,
}

struct Member {
    name: Option<String>,
    size: Option<u64>,
    modified: FILETIME,
    directory: bool,
    encrypted: bool,
    continued: bool,
    link: Option<Option<String>>,
}

struct Rar<'a, 'b> {
    handle: *const sys::Handle,
    flags: c_uint,
    state: *mut State<'a, 'b>,
    _library: MutexGuard<'static, ()>,
}

impl<'a, 'b> Rar<'a, 'b> {
    fn open(path: &Path, mode: c_uint, state: State<'a, 'b>) -> io::Result<Self> {
        let library = LIBRARY
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let name = extended_path(path);
        let state = Box::into_raw(Box::new(state));
        let mut data = OpenData {
            name: ptr::null(),
            name_wide: name.as_ptr(),
            mode,
            result: 0,
            comment: ptr::null_mut(),
            comment_size: [0; 3],
            flags: 0,
            callback: Some(callback),
            user: state as isize,
            options: 0,
            comment_wide: ptr::null_mut(),
            reserved: [0; 25],
        };
        let handle = unsafe { sys::RAROpenArchiveEx((&raw mut data).cast()) };
        // From here on, dropping the archive also frees the state.
        let archive = Self {
            handle,
            flags: data.flags,
            state,
            _library: library,
        };
        if handle.is_null() || data.result != 0 {
            return Err(archive.error(data.result as c_int));
        }
        Ok(archive)
    }

    fn state(&mut self) -> &mut State<'a, 'b> {
        // The library uses the state only during calls, which also need `&mut self`.
        unsafe { &mut *self.state }
    }

    fn output(&mut self) -> &mut Output<'b> {
        self.state().output.as_deref_mut().expect("an output")
    }

    fn error(&self, code: c_int) -> io::Error {
        let state = unsafe { &mut *self.state };
        if let Some(error) = state.error.take() {
            return error;
        }
        if let Some(name) = state.missing.take() {
            return io::Error::other(format!("A part of this split archive is missing: {name}"));
        }
        io::Error::other(match code {
            sys::ERAR_NO_MEMORY => "There is not enough memory to unpack this archive.",
            sys::ERAR_BAD_ARCHIVE | sys::ERAR_UNKNOWN_FORMAT => {
                "This is not a RAR archive, or it needs a newer version of Filehelm."
            }
            sys::ERAR_EOPEN | sys::ERAR_EREAD => "The archive could not be read.",
            sys::ERAR_MISSING_PASSWORD | sys::ERAR_BAD_PASSWORD => PASSWORD,
            LARGE_DICTIONARY => "Unpacking this archive needs more than 4 GB of memory.",
            _ => DAMAGED,
        })
    }

    fn next(&mut self) -> io::Result<Option<Member>> {
        let mut link_name = vec![0_u16; NAME_UNITS];
        // An all-zero header is what the library expects to be given.
        let mut header: Box<HeaderData> = unsafe { Box::new(std::mem::zeroed()) };
        header.link_name = link_name.as_mut_ptr();
        header.link_size = NAME_UNITS as c_uint;
        let code = unsafe { sys::RARReadHeaderEx(self.handle, (&raw mut *header).cast()) };
        match code {
            sys::ERAR_SUCCESS => {}
            sys::ERAR_END_ARCHIVE => return Ok(None),
            code => return Err(self.error(code)),
        }
        let HeaderData {
            flags,
            size,
            host,
            attributes,
            link,
            modified,
            name_wide,
            ..
        } = *header;
        let size = u64::from(size[1]) << 32 | u64::from(size[0]);
        let special = if host == HOST_WINDOWS {
            attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        } else {
            attributes & UNIX_KIND == UNIX_LINK
        };
        Ok(Some(Member {
            name: text(&name_wide),
            size: (size != UNKNOWN_SIZE).then_some(size),
            modified: filetime(u64::from(modified[1]) << 32 | u64::from(modified[0])),
            directory: flags & sys::RHDF_DIRECTORY != 0,
            encrypted: flags & sys::RHDF_ENCRYPTED != 0,
            continued: flags & sys::RHDF_SPLITBEFORE != 0,
            link: match link {
                HARD_LINK | FILE_COPY => Some(text(&link_name)),
                0 if !special => None,
                _ => Some(None),
            },
        }))
    }

    /// Decodes the current member. Its data goes to the output only when `save` is set.
    fn process(&mut self, save: bool) -> io::Result<()> {
        // Solid archives decode skipped members too, and only the test mode can be canceled.
        let solid = self.flags & sys::ROADF_SOLID != 0;
        let operation = if save || (solid && self.state().output.is_some()) {
            sys::RAR_TEST
        } else {
            sys::RAR_SKIP
        };
        self.state().saving = save;
        let code =
            unsafe { sys::RARProcessFileW(self.handle, operation, ptr::null(), ptr::null()) };
        self.state().saving = false;
        if code != sys::ERAR_SUCCESS || self.state().error.is_some() {
            return Err(self.error(code));
        }
        Ok(())
    }
}

impl Drop for Rar<'_, '_> {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                sys::RARCloseArchive(self.handle);
            }
            drop(Box::from_raw(self.state));
        }
    }
}

/// Names that fill the whole buffer may be cut off, and broken names can't be shown.
fn text(units: &[u16]) -> Option<String> {
    let end = units.iter().position(|&unit| unit == 0)?;
    (end < units.len() - 1)
        .then(|| String::from_utf16(&units[..end]).ok())
        .flatten()
}

extern "C" fn callback(event: c_uint, user: isize, first: isize, second: isize) -> c_int {
    const CONTINUE: c_int = 1;
    const STOP: c_int = -1;
    let state = unsafe { &mut *(user as *mut State) };
    let result = match event {
        sys::UCM_PROCESSDATA => match &mut state.output {
            Some(output) if state.saving => {
                let length = usize::try_from(second).unwrap_or(0);
                if length == 0 {
                    return CONTINUE;
                }
                output.write(unsafe { std::slice::from_raw_parts(first as *const u8, length) })
            }
            _ => current(&state.check),
        },
        sys::UCM_CHANGEVOLUMEW if second == sys::RAR_VOL_ASK => {
            let name = unsafe { windows::core::PCWSTR(first as *const u16).to_string() };
            let name = name.unwrap_or_default();
            state.missing = Some(
                Path::new(&name)
                    .file_name()
                    .map_or_else(|| name.clone(), |name| name.to_string_lossy().into_owned()),
            );
            return STOP;
        }
        sys::UCM_CHANGEVOLUMEW => current(&state.check),
        sys::UCM_CHANGEVOLUME if second == sys::RAR_VOL_NOTIFY => return CONTINUE,
        // Passwords are not supported, and huge dictionaries could exhaust memory.
        sys::UCM_CHANGEVOLUME | sys::UCM_NEEDPASSWORD | sys::UCM_NEEDPASSWORDW | UCM_LARGEDICT => {
            return STOP;
        }
        _ => return 0,
    };
    match result {
        Ok(()) => CONTINUE,
        Err(error) => {
            state.error.get_or_insert(error);
            STOP
        }
    }
}

pub fn sizes(
    path: &Path,
    check: &dyn Fn() -> bool,
    add: &mut dyn FnMut(&str, u64),
) -> io::Result<()> {
    let state = State {
        output: None,
        check,
        saving: false,
        error: None,
        missing: None,
    };
    let mut archive = Rar::open(path, sys::RAR_OM_LIST, state)?;
    while let Some(member) = archive.next()? {
        current(&check)?;
        if let (Some(name), Some(size), false) = (&member.name, member.size, member.directory) {
            add(name, size);
        }
        archive.process(false)?;
    }
    Ok(())
}

pub fn unpack(path: &Path, output: &mut Output) -> io::Result<()> {
    let check = output.check;
    let state = State {
        output: Some(output),
        check,
        saving: false,
        error: None,
        missing: None,
    };
    let mut archive = Rar::open(path, sys::RAR_OM_EXTRACT, state)?;
    let later = || {
        io::Error::other("This is a later part of a split archive. Unpack its first part instead.")
    };
    let volume = sys::ROADF_VOLUME | sys::ROADF_NEWNUMBERING;
    if archive.flags & volume == volume && archive.flags & sys::ROADF_FIRSTVOLUME == 0 {
        return Err(later());
    }
    // RAR stores a repeated file as a reference to its first copy.
    let mut saved = HashMap::<String, PathBuf>::new();
    let key = |name: &str| name.replace('\\', "/");
    let mut buffer = vec![0; 256 * 1024];
    while let Some(member) = archive.next()? {
        if member.continued {
            return Err(later());
        }
        let Some(name) = member.name else {
            archive
                .output()
                .summary
                .leave_out("a name that can't be shown");
            archive.process(false)?;
            continue;
        };
        if member.directory && member.link.is_none() {
            archive.output().folder(&name, member.modified)?;
            archive.process(false)?;
        } else if let Some(original) = &member.link {
            let original = original
                .as_ref()
                .and_then(|original| saved.get(&key(original)))
                .cloned();
            let output = archive.output();
            if let Some(original) = original {
                let size = original.metadata()?.len();
                if output.start(&name, Some(size), member.modified)? {
                    output.copy(&mut File::open(&original)?, &mut buffer)?;
                    saved.insert(key(&name), output.finish()?);
                }
            } else if output.wants(&name) {
                output.summary.leave_out(&name);
            }
            archive.process(false)?;
        } else {
            let save = archive
                .output()
                .start(&name, member.size, member.modified)?;
            if save && member.encrypted {
                return Err(io::Error::other(PASSWORD));
            }
            archive.process(save)?;
            if save {
                let path = archive.output().finish()?;
                saved.insert(key(&name), path);
            }
        }
    }
    Ok(())
}
