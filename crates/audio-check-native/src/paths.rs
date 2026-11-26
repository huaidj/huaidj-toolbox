//! Hold ordinary directory identities so a path cannot redirect owned I/O.
use crate::{engine::identity, error};
use huaidj_job_core::{ErrorCode, JobError};
use std::{
    ffi::c_void,
    fs::{File, OpenOptions},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
};
struct DirectoryPin {
    path: PathBuf,
    file: File,
    identity: String,
}
pub(crate) struct DirectoryPins {
    pins: Vec<DirectoryPin>,
    pub(crate) outer_boundary: Option<PathBuf>,
}
fn try_open_dir(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .access_mode(0)
        .share_mode(3)
        .custom_flags(0x02200000)
        .open(path)
}
fn open_dir(path: &Path) -> Result<File, JobError> {
    // A zero-access metadata handle reads no directory contents and needs no
    // DIRECTORY_READ_DATA/READ_ATTRIBUTES grant. Windows still enforces sharing
    // and permits supported identity queries. Never change ACLs or read contents.
    let f = try_open_dir(path).map_err(|e| {
        error(
            ErrorCode::Io,
            &format!(
                "cannot hold ordinary directory lifetime (OS {:?}, {})",
                e.raw_os_error(),
                path.to_string_lossy().chars().take(240).collect::<String>()
            ),
        )
    })?;
    let m = f
        .metadata()
        .map_err(|_| error(ErrorCode::Io, "directory metadata unavailable"))?;
    if !m.is_dir() || m.file_attributes() & 0x400 != 0 {
        return Err(error(
            ErrorCode::UnsafePath,
            "directory handle is not an ordinary directory",
        ));
    }
    Ok(f)
}
impl DirectoryPins {
    pub(crate) fn acquire(path: &Path) -> Result<Self, JobError> {
        let mut pins = Vec::new();
        let mut outer_boundary = None;
        // Only metadata handles, no directory listing/content. If an outer ancestor
        // is OS-denied, stop there without retries/escalation/ACL changes. Such a
        // boundary is explicit; relative owned-directory I/O below does not depend
        // on its path stability, and all retained path identities are rechecked.
        for p in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
            if let Err(e) = try_open_dir(p) {
                if e.raw_os_error() == Some(5) && !pins.is_empty() {
                    outer_boundary = Some(p.to_owned());
                    break;
                }
                return Err(error(
                    ErrorCode::Io,
                    "required directory lifetime unavailable",
                ));
            }
            let file = open_dir(p)?;
            let id = identity(&file)?;
            pins.push(DirectoryPin {
                path: p.to_owned(),
                file,
                identity: id,
            });
        }
        pins.reverse();
        let held = Self {
            pins,
            outer_boundary,
        };
        held.validate()?;
        Ok(held)
    }
    pub(crate) fn validate(&self) -> Result<(), JobError> {
        for p in &self.pins {
            let current = open_dir(&p.path)?;
            if identity(&p.file)? != p.identity || identity(&current)? != p.identity {
                return Err(error(
                    ErrorCode::Conflict,
                    "ordinary directory identity changed",
                ));
            }
        }
        Ok(())
    }
    pub(crate) fn create_child(&mut self, path: &Path) -> Result<(), JobError> {
        self.validate()?;
        let parent = self
            .pins
            .last()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "output parent is missing"))?;
        if Some(parent.path.as_path()) != path.parent() {
            return Err(error(
                ErrorCode::UnsafePath,
                "output parent does not match pinned directory",
            ));
        }
        let name = path
            .file_name()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "output leaf missing"))?;
        let mut wide: Vec<u16> = name.encode_wide().collect();
        let length = u16::try_from(wide.len() * 2)
            .map_err(|_| error(ErrorCode::LimitExceeded, "output name too long"))?;
        let mut unicode = UnicodeString {
            length,
            max_length: length,
            buffer: wide.as_mut_ptr(),
        };
        let mut attributes = ObjectAttributes {
            length: std::mem::size_of::<ObjectAttributes>() as u32,
            root: parent.file.as_raw_handle(),
            name: &mut unicode,
            attributes: 0x40,
            security: std::ptr::null_mut(),
            quality: std::ptr::null_mut(),
        };
        let mut io = IoStatus {
            status: 0,
            information: 0,
        };
        let mut handle = std::ptr::null_mut();
        // SAFETY: local Windows SDK26100 winternl.h signatures/structures. Synchronous
        // FILE_CREATE|DIRECTORY relative to OUR held parent atomically returns the NEW
        // directory handle with no SHARE_DELETE; no create-then-open replacement gap.
        // All buffers/parent remain live; API retains none of these Rust pointers.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                0x00100080,
                &mut attributes,
                &mut io,
                std::ptr::null(),
                0x10,
                3,
                2,
                0x00200021,
                std::ptr::null_mut(),
                0,
            )
        };
        if status < 0 || handle.is_null() {
            return Err(error(
                ErrorCode::Conflict,
                "run directory must be new and creatable under its held parent",
            ));
        }
        // SAFETY: successful NtCreateFile transfers exactly one owned file handle.
        let file = unsafe { File::from_raw_handle(handle) };
        if io.information != 2 {
            return Err(error(
                ErrorCode::Conflict,
                "output directory was not freshly created",
            ));
        }
        let id = identity(&file)?;
        self.pins.push(DirectoryPin {
            path: path.to_owned(),
            file,
            identity: id,
        });
        self.validate()
    }
    pub(crate) fn create_file(&self, name: &str) -> Result<File, JobError> {
        self.validate()?;
        if !matches!(
            name,
            "job_request.json" | "report.json" | "report.html" | "job_result.json"
        ) {
            return Err(error(
                ErrorCode::UnsafePath,
                "unexpected owned artifact name",
            ));
        }
        let root = self
            .pins
            .last()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "held output root unavailable"))?;
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        let length = (wide.len() * 2) as u16;
        let mut unicode = UnicodeString {
            length,
            max_length: length,
            buffer: wide.as_mut_ptr(),
        };
        let mut attributes = ObjectAttributes {
            length: std::mem::size_of::<ObjectAttributes>() as u32,
            root: root.file.as_raw_handle(),
            name: &mut unicode,
            attributes: 0x40,
            security: std::ptr::null_mut(),
            quality: std::ptr::null_mut(),
        };
        let mut io = IoStatus {
            status: 0,
            information: 0,
        };
        let mut handle = std::ptr::null_mut();
        // SAFETY: fixed single-component name, same verified SDK ABI, live OUR root.
        // FILE_CREATE is never an overwrite; handle-relative I/O cannot be redirected
        // by replacing an inaccessible outer ancestor. Returned file denies writes
        // and deletion by others while our job receipt is being completed.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                0xC0100000,
                &mut attributes,
                &mut io,
                std::ptr::null(),
                0x80,
                1,
                2,
                0x00200060,
                std::ptr::null_mut(),
                0,
            )
        };
        if status < 0 || handle.is_null() {
            return Err(error(
                ErrorCode::Io,
                "cannot create new artifact in held output directory",
            ));
        }
        let file = unsafe { File::from_raw_handle(handle) };
        if io.information != 2 {
            return Err(error(
                ErrorCode::Conflict,
                "artifact was not freshly created",
            ));
        }
        Ok(file)
    }
}
#[repr(C)]
struct UnicodeString {
    length: u16,
    max_length: u16,
    buffer: *mut u16,
}
#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root: *mut c_void,
    name: *mut UnicodeString,
    attributes: u32,
    security: *mut c_void,
    quality: *mut c_void,
}
#[repr(C)]
struct IoStatus {
    status: usize,
    information: usize,
}
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtCreateFile(
        handle: *mut *mut c_void,
        access: u32,
        attributes: *mut ObjectAttributes,
        io: *mut IoStatus,
        allocation: *const i64,
        file_attributes: u32,
        share: u32,
        disposition: u32,
        options: u32,
        ea: *mut c_void,
        ea_length: u32,
    ) -> i32;
}
