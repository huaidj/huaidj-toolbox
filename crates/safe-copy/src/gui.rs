use huaidj_djset_plan_preview::{Kind, Session};
use std::{ffi::c_void, mem::size_of, path::PathBuf, ptr};
type Handle = isize;
type Procedure = unsafe extern "system" fn(Handle, u32, usize, isize) -> isize;
#[repr(C)]
struct Class {
    style: u32,
    procedure: Option<Procedure>,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu: *const u16,
    name: *const u16,
}
#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}
#[repr(C)]
#[derive(Default)]
struct Message {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: Point,
    private: u32,
}
#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
struct OpenFile {
    size: u32,
    owner: Handle,
    instance: Handle,
    filter: *const u16,
    custom_filter: *mut u16,
    max_custom_filter: u32,
    filter_index: u32,
    file: *mut u16,
    max_file: u32,
    file_title: *mut u16,
    max_file_title: u32,
    initial_directory: *const u16,
    title: *const u16,
    flags: u32,
    file_offset: u16,
    extension_offset: u16,
    default_extension: *const u16,
    data: isize,
    hook: isize,
    template: *const u16,
    reserved: *mut c_void,
    reserved_value: u32,
    flags_ex: u32,
}
#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(class: *const Class) -> u16;
    fn CreateWindowExW(
        exstyle: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        param: *mut c_void,
    ) -> Handle;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn ShowWindow(window: Handle, command: i32) -> i32;
    fn UpdateWindow(window: Handle) -> i32;
    fn GetMessageW(message: *mut Message, window: Handle, min: u32, max: u32) -> i32;
    fn TranslateMessage(message: *const Message) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn IsDialogMessageW(window: Handle, message: *mut Message) -> i32;
    fn PostQuitMessage(code: i32);
    fn DestroyWindow(window: Handle) -> i32;
    fn SetWindowTextW(window: Handle, text: *const u16) -> i32;
    fn SendMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn GetClientRect(window: Handle, rect: *mut Rect) -> i32;
    fn MoveWindow(window: Handle, x: i32, y: i32, width: i32, height: i32, repaint: i32) -> i32;
    fn LoadCursorW(instance: Handle, name: *const u16) -> Handle;
    fn MessageBoxW(window: Handle, text: *const u16, title: *const u16, style: u32) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
}
#[link(name = "gdi32")]
extern "system" {
    fn GetStockObject(object: i32) -> Handle;
}
#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(file: *mut OpenFile) -> i32;
    fn CommDlgExtendedError() -> u32;
}

#[derive(Default)]
struct App {
    session: Session,
    playlist: Handle,
    files: Handle,
    heading: Handle,
    playlist_button: Handle,
    files_button: Handle,
}
// Accessed only from the single GUI thread; no App references are held across
// modal file selection or message dispatch. Cleared before the owning Box drops.
static mut APP: *mut App = ptr::null_mut();
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
pub fn error(s: &str) {
    unsafe {
        MessageBoxW(0, wide(s).as_ptr(), wide("保存计划预览").as_ptr(), 0x10);
    }
}
unsafe fn child(parent: Handle, class: &str, text: &str, id: isize, style: u32) -> Handle {
    let h = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(text).as_ptr(),
        0x50000000 | style,
        0,
        0,
        1,
        1,
        parent,
        id,
        GetModuleHandleW(ptr::null()),
        ptr::null_mut(),
    );
    if h != 0 {
        SendMessageW(h, 0x30, GetStockObject(17) as usize, 1);
    }
    h
}
unsafe fn choose(owner: Handle, kind: Kind) -> std::result::Result<Option<PathBuf>, String> {
    let mut buffer = vec![0u16; 32768];
    let filter = wide("保存的 JSON 计划\0*.json\0\0");
    let title = wide(if kind == Kind::Playlist {
        "选择 playlist-write-plan.json（歌单计划）"
    } else {
        "选择 file-organize-plan.json（文件预览）"
    });
    use std::os::windows::ffi::OsStrExt;
    let initial = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("fixtures")))
        .map(|p| {
            p.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<_>>()
        });
    let mut args: OpenFile = std::mem::zeroed();
    args.size = size_of::<OpenFile>() as u32;
    args.owner = owner;
    args.filter = filter.as_ptr();
    args.filter_index = 1;
    args.file = buffer.as_mut_ptr();
    args.max_file = buffer.len() as u32;
    args.title = title.as_ptr();
    args.initial_directory = initial.as_ref().map_or(ptr::null(), |p| p.as_ptr());
    args.flags = 0x80000 | 0x1000 | 0x800 | 0x8 | 0x2000000; // Explorer/file/path must exist/no cwd change/no Recent entry.
    if GetOpenFileNameW(&mut args) == 0 {
        let e = CommDlgExtendedError();
        if e == 0 {
            return Ok(None);
        }
        return Err(format!("文件选择器失败：{e}"));
    }
    let len = buffer
        .iter()
        .position(|v| *v == 0)
        .ok_or("文件名没有结束符")?;
    use std::os::windows::ffi::OsStringExt;
    Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..len],
    ))))
}
unsafe fn layout(window: Handle) {
    if APP.is_null() {
        return;
    }
    let mut rect = Rect::default();
    GetClientRect(window, &mut rect);
    let width = (rect.right - 24).max(100);
    let height = (rect.bottom - 128).max(100) / 2;
    let app = &*APP;
    MoveWindow(app.heading, 12, 10, width, 48, 1);
    MoveWindow(app.playlist_button, 12, 62, 240, 32, 1);
    MoveWindow(app.files_button, 268, 62, 240, 32, 1);
    MoveWindow(app.playlist, 12, 104, width, height, 1);
    MoveWindow(app.files, 12, 116 + height, width, height, 1);
}
unsafe extern "system" fn procedure(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match message {
        1 => {
            let app = &mut *APP;
            app.heading = child(window, "STATIC", "打开保存的歌单计划或文件预览。上下两份输入独立展示，未通过共同哈希验证关联。\r\n不会读取音频、复制文件、写曲库或连接账号；当前源/目标存在性未核查。", 103, 0);
            app.playlist_button = child(window, "BUTTON", "打开歌单计划（上面板）", 101, 0x10000);
            app.files_button = child(window, "BUTTON", "打开文件预览（下面板）", 102, 0x10000);
            let style = 4 | 0x40 | 0x80 | 0x800 | 0x200000 | 0x100000 | 0x800000 | 0x10000;
            app.playlist = child(
                window,
                "EDIT",
                "歌单计划尚未载入：可检查选中曲序与跳过项。",
                104,
                style,
            );
            app.files = child(
                window,
                "EDIT",
                "文件预览尚未载入：目标冲突尚未核查。",
                105,
                style,
            );
            if [
                app.heading,
                app.playlist_button,
                app.files_button,
                app.playlist,
                app.files,
            ]
            .contains(&0)
            {
                return -1;
            }
            SendMessageW(app.playlist, 0xc5, 4_000_000, 0);
            SendMessageW(app.files, 0xc5, 4_000_000, 0);
            layout(window);
            0
        }
        5 => {
            layout(window);
            0
        }
        0x111 if wparam >> 16 == 0 && matches!(wparam & 0xffff, 101 | 102) => {
            let kind = if wparam & 0xffff == 101 {
                Kind::Playlist
            } else {
                Kind::Files
            };
            let selected = choose(window, kind);
            match selected {
                Ok(Some(path)) => {
                    let today: chrono::DateTime<chrono::Utc> = std::time::SystemTime::now().into();
                    let result = huaidj_djset_plan_preview::load(&path, today.date_naive());
                    let app = &mut *APP;
                    let replaced = app.session.replace(kind, result);
                    let (handle, preview) = if kind == Kind::Playlist {
                        (app.playlist, &app.session.playlist)
                    } else {
                        (app.files, &app.session.files)
                    };
                    let text = match replaced {
                        Ok(()) => preview
                            .as_ref()
                            .expect("successful replace has a preview")
                            .text(),
                        Err(e) => format!("本面板预览未载入，旧预览已清除。\r\n{e}"),
                    };
                    SetWindowTextW(handle, wide(&text).as_ptr());
                }
                Ok(None) => (),
                Err(e) => error(&e),
            }
            0
        }
        2 => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}
pub fn run() -> std::result::Result<(), String> {
    let mut app = Box::<App>::default();
    unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let name = wide("MixtapeSavedDjSetPlanPreview010");
        let class = Class {
            style: 3,
            procedure: Some(procedure),
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: 0,
            cursor: LoadCursorW(0, 32512usize as *const u16),
            background: 6,
            menu: ptr::null(),
            name: name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            return Err("无法注册预览窗口".into());
        }
        APP = &mut *app;
        let window = CreateWindowExW(
            0,
            name.as_ptr(),
            wide("按已有 DJ SET 曲序整理 · 保存计划只读预览").as_ptr(),
            0x00cf0000,
            i32::MIN,
            i32::MIN,
            1200,
            850,
            0,
            0,
            instance,
            ptr::null_mut(),
        );
        if window == 0 {
            APP = ptr::null_mut();
            return Err("无法创建预览窗口".into());
        }
        ShowWindow(window, 5);
        UpdateWindow(window);
        let mut message = Message::default();
        loop {
            let result = GetMessageW(&mut message, 0, 0, 0);
            if result == -1 {
                DestroyWindow(window);
                APP = ptr::null_mut();
                return Err("窗口消息读取失败".into());
            }
            if result == 0 {
                break;
            }
            if IsDialogMessageW(window, &mut message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        APP = ptr::null_mut();
    }
    Ok(())
}
