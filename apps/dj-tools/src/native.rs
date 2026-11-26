//! WRY/WebView2 child in a normal Win32 window; no browser tab or web server.
use super::*;
use std::{
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, Sender},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::{CreateSolidBrush, DeleteObject},
    System::{Com::*, LibraryLoader::GetModuleHandleW},
    UI::{Controls::Dialogs::*, HiDpi::*, Shell::*, WindowsAndMessaging::*},
};
use wry::{
    dpi::{PhysicalPosition, PhysicalSize},
    raw_window_handle::{HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle},
    WebView, WebViewBuilder, WebViewExtWindows,
};
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
/// 界面加载失败的原因分类：HRESULT 决定给用户哪一句人话。
///
/// 用户实测（2026-10-14）：已有实例占着 WebView2 的用户数据目录时，
/// `0x800700AA`（ERROR_BUSY「资源在使用中」）被误报成「请核对 WebView2 Runtime」，
/// 会把用户引去重装 WebView2——真正该做的是先关掉/切到已打开的那个窗口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WebviewFailure {
    /// 已经有实例占着 WebView2 的用户数据目录（0x800700AA ERROR_BUSY / 共享冲突 0x80070020）。
    AlreadyRunning,
    /// 真的没有 WebView2 运行时（0x80040154 REGDB_E_CLASSNOTREG 等）。
    MissingRuntime,
    /// 其它：保留原始诊断，给一句通用人话。
    Other,
}

/// 只看错误文本，判断是「已有实例」还是「缺运行时」。
pub(super) fn classify_webview_error(raw: &str) -> WebviewFailure {
    let upper = raw.to_ascii_uppercase();
    for code in ["0X800700AA", "0X80070020"] {
        if upper.contains(code) {
            return WebviewFailure::AlreadyRunning;
        }
    }
    for phrase in ["在使用中", "资源已被占用", "being used", "sharing violation"] {
        if raw.contains(phrase) || upper.contains(&phrase.to_ascii_uppercase()) {
            return WebviewFailure::AlreadyRunning;
        }
    }
    for code in ["0X80040154", "0X8007007E"] {
        if upper.contains(code) {
            return WebviewFailure::MissingRuntime;
        }
    }
    if upper.contains("WEBVIEW2") || raw.contains("找不到指定的模块") {
        return WebviewFailure::MissingRuntime;
    }
    WebviewFailure::Other
}

/// 上屏文案：只有真的缺运行时才提「安装/核对 WebView2」。
pub(super) fn webview_failure_text(failure: WebviewFailure, raw: &str) -> String {
    match failure {
        WebviewFailure::AlreadyRunning => "工具箱已经在运行了（或者刚关掉还没退干净）。请先切到已经打开的窗口；如果它确实已经关掉了，等几秒钟再打开一次。".to_owned(),
        WebviewFailure::MissingRuntime => "这台机器缺少「WebView2 运行时」，界面显示不出来。请安装 Microsoft Edge WebView2 Runtime（微软官方免费组件，装完再打开本程序）：https://go.microsoft.com/fwlink/p/?LinkId=2124703".to_owned(),
        WebviewFailure::Other => format!("无法加载界面。技术详情：{raw}"),
    }
}

/// 已有实例时把那个窗口带到前台；找不到就当没做成（不报错也不编造）。
fn focus_existing_window(tool: Tool) -> bool {
    let class = wide("MixtapeDJTaskWindow");
    let caption = wide(tool.title());
    unsafe {
        let hwnd = FindWindowW(class.as_ptr(), caption.as_ptr());
        if hwnd.is_null() {
            return false;
        }
        ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
    }
    true
}
// Local startup diagnostics contain only lifecycle markers, no library data.
fn startup_event(path: &Path, event: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{event}");
    }
}
fn allow_local_navigation(url: &str, initial_html: &AtomicBool) -> bool {
    if url == "about:blank" || url == "http://localhost/" || url == "http://localhost" {
        return true;
    }
    // WebView2 NavigateToString reports its supplied HTML as a data URL on this runtime.
    // Permit only the initial built-in HTML load; subsequent data/remote pages stay blocked.
    let html = url.strip_prefix("data:text/html")
        .is_some_and(|tail| tail.starts_with(',') || tail.starts_with(';'));
    html && initial_html.swap(false, Ordering::SeqCst)
}
struct Parent(HWND);
impl HasWindowHandle for Parent {
    fn window_handle(
        &self,
    ) -> std::result::Result<WindowHandle<'_>, wry::raw_window_handle::HandleError> {
        let raw = Win32WindowHandle::new(std::num::NonZeroIsize::new(self.0 as isize).unwrap());
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(raw)) })
    }
}
struct App {
    web: Option<WebView>,
    tx: Sender<Action>,
    rx: Receiver<Value>,
    cancel: Arc<AtomicBool>,
    sequence: u64,
    busy: bool,
    results_dir: Option<PathBuf>,
    // 运行数据目录（日志、处理记录、更新暂存都在这里）；「关于」页的
    // 「打开日志位置」直接打开它，不做任何写入。
    data_root: PathBuf,
    // Smallest window that still shows the left capability column without
    // squeezing the page behind it.
    min_size: (f64, f64),
}
impl App {
    fn deliver(&mut self, mut value: Value) {
        self.sequence += 1;
        value["sequence"] = json!(self.sequence);
        if value["kind"] == "result" {
            self.busy = false;
            self.results_dir = value["view"]["report"]["outputs"]
                .as_array()
                .and_then(|rows| rows.first())
                .and_then(|row| row["output"]["path"].as_str())
                .and_then(|path| Path::new(path).parent())
                .map(Path::to_owned);
        }
        if let Some(web) = &self.web {
            let _ = web.evaluate_script(&format!("window.huaidj?.receive({value});"));
        }
    }
}
unsafe fn pick_files(hwnd: HWND) -> Vec<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let filter=wide("音乐文件\0*.wav;*.flac;*.mp3;*.m4a;*.aac;*.aiff;*.aif;*.ogg;*.opus;*.wma;*.wv;*.caf;*.ape;*.ncm;*.qmc*;*.mflac*;*.mgg*;*.mmp4;*.tkm;*.kgm*;*.kgg;*.vpr;*.kwm;*.bkc*\0所有文件\0*.*\0");
    let mut dialog: OPENFILENAMEW = zeroed();
    dialog.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = hwnd;
    dialog.lpstrFile = buffer.as_mut_ptr();
    dialog.nMaxFile = buffer.len() as u32;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_EXPLORER | OFN_ALLOWMULTISELECT | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut dialog) == 0 {
        return vec![];
    }
    let parts = buffer
        .split(|c| *c == 0)
        .take_while(|p| !p.is_empty())
        .map(String::from_utf16_lossy)
        .collect::<Vec<_>>();
    if parts.len() == 1 {
        return vec![PathBuf::from(&parts[0])];
    }
    parts[1..]
        .iter()
        .map(|name| Path::new(&parts[0]).join(name))
        .collect()
}
unsafe fn pick_output(hwnd: HWND) -> Option<PathBuf> {
    browse_folder(hwnd, "选择新副本的保存位置")
}
/// 统一入口的「添加我的下载文件夹」：只挑一个文件夹，不读内容。
unsafe fn pick_source_folder(hwnd: HWND) -> Option<PathBuf> {
    browse_folder(hwnd, "选择你下载音乐时用的文件夹")
}
/// Q30：入库页的导入集选择器（只读核对前的一次性选择）。
unsafe fn pick_import_folder(hwnd: HWND) -> Option<PathBuf> {
    browse_folder(hwnd, "选择导入集文件夹（里面有一份导入清单和歌单文件夹）")
}
unsafe fn browse_folder(hwnd: HWND, caption: &str) -> Option<PathBuf> {
    let title = wide(caption);
    let mut info: BROWSEINFOW = zeroed();
    info.hwndOwner = hwnd;
    info.lpszTitle = title.as_ptr();
    info.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX;
    let pidl = SHBrowseForFolderW(&info);
    if pidl.is_null() {
        return None;
    }
    let mut path = vec![0u16; 32768];
    let ok = SHGetPathFromIDListW(pidl, path.as_mut_ptr());
    CoTaskMemFree(pidl.cast());
    if ok == 0 {
        None
    } else {
        Some(PathBuf::from(String::from_utf16_lossy(
            &path[..path.iter().position(|v| *v == 0).unwrap_or(0)],
        )))
    }
}
unsafe fn pick_key(hwnd:HWND,kind:provided_keys::Kind)->Option<PathBuf>{
    let mut buffer=vec![0u16;32768];
    let (title,filter)=match kind{
        provided_keys::Kind::File=>("选择你已有的歌曲密钥文件","歌曲密钥\0*.key;*.txt\0所有文件\0*.*\0"),
        provided_keys::Kind::Database=>("选择你已有的歌曲密钥数据库副本","数据库副本\0*.db;*.sqlite;*.sqlite3\0所有文件\0*.*\0"),
    };
    let title=wide(title);let filter=wide(filter);let mut dialog:OPENFILENAMEW=zeroed();
    dialog.lStructSize=size_of::<OPENFILENAMEW>() as u32;dialog.hwndOwner=hwnd;
    dialog.lpstrTitle=title.as_ptr();dialog.lpstrFile=buffer.as_mut_ptr();dialog.nMaxFile=buffer.len() as u32;
    dialog.lpstrFilter=filter.as_ptr();dialog.Flags=OFN_FILEMUSTEXIST|OFN_EXPLORER|OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut dialog)==0{return None;}
    let len=buffer.iter().position(|v|*v==0)?;Some(PathBuf::from(String::from_utf16_lossy(&buffer[..len])))
}
// WM_GETMINMAXINFO can arrive before WM_NCCREATE-style setup, so the walk
// tolerates a missing App and falls back to the shared default.
unsafe fn app_min_size(hwnd: HWND) -> (f64, f64) {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App;
    if ptr.is_null() {
        (860.0, 640.0)
    } else {
        (*ptr).min_size
    }
}
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_GETMINMAXINFO {
        let info = &mut *(l as *mut MINMAXINFO);
        let scale = GetDpiForWindow(hwnd).max(96) as f64 / 96.0;
        let (min_width, min_height) = app_min_size(hwnd);
        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: (min_width * scale) as i32,
            bottom: (min_height * scale) as i32,
        };
        AdjustWindowRectExForDpi(
            &mut bounds,
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            (96.0 * scale) as u32,
        );
        info.ptMinTrackSize = POINT {
            x: bounds.right - bounds.left,
            y: bounds.bottom - bounds.top,
        };
        return 0;
    }
    if msg == WM_DPICHANGED {
        let rect = &*(l as *const RECT);
        SetWindowPos(
            hwnd,
            null_mut(),
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        return 0;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if !ptr.is_null() {
        let app = &mut *ptr;
        match msg {
            WM_SETFOCUS | WM_ENTERSIZEMOVE => {
                if let Some(web) = &app.web {
                    let _ = web.focus();
                }
            }
            WM_MOVE | WM_MOVING | WM_WINDOWPOSCHANGED | WM_EXITSIZEMOVE => {
                // build_as_child does not install Wry's top-level parent
                // subclass. Notify WebView2 when this ancestor moves so
                // SELECT popups and accessibility use the current position.
                if let Some(web) = &app.web {
                    let _ = web.controller().NotifyParentWindowPositionChanged();
                }
            }
            WM_TIMER => {
                while let Ok(event) = app.rx.try_recv() {
                    app.deliver(event);
                }
                return 0;
            }
            WM_SIZE => {
                if w == SIZE_MINIMIZED as usize {
                    return 0;
                }
                if let Some(web) = &app.web {
                    let mut r: RECT = zeroed();
                    GetClientRect(hwnd, &mut r);
                    let _ = web.set_bounds(wry::Rect {
                        position: PhysicalPosition::new(0, 0).into(),
                        size: PhysicalSize::new(
                            (r.right - r.left).max(1) as u32,
                            (r.bottom - r.top).max(1) as u32,
                        )
                        .into(),
                    });
                }
                return 0;
            }
            WM_CLOSE if app.busy => {
                app.deliver(json!({"kind":"progress","message":"处理仍在进行，请先停止处理并等待结果后关闭。"}));
                return 0;
            }
            _ => {}
        }
    }
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    DefWindowProcW(hwnd, msg, w, l)
}
pub fn open(tool: Tool) -> Result<()> {
    // Validate the exact package before creating state, COM objects or a window.
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let runtime = startup::Runtime::load(exe.parent().ok_or("runtime missing")?)?;
    runtime.check()?;
    let data_root = runtime.data_root.clone();
    let mut controller = Controller::new(tool, runtime.backend.clone(), data_root.clone())?;
    controller.registry = runtime.registry.clone();
    runtime.check()?;
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let startup_log=data_root.join(format!("native-startup-{tool:?}-{}.log", std::process::id()));
        startup_event(&startup_log, "controller_created");
        let mut web_context =
            wry::WebContext::new(Some(data_root.join(format!("webview-cache-{tool:?}"))));
        let cancel = controller.cancel.clone();
        let (tx, requests) = mpsc::channel::<Action>();
        let (events, rx) = mpsc::channel::<Value>();
        let worker_events = events.clone();
        std::thread::spawn(move || {
            for request in requests {
                let response = controller.perform(request, &|v| {
                    let mut event = v;
                    event["kind"] = json!("progress");
                    let _ = worker_events.send(event);
                });
                *controller.active.lock().unwrap() = None;
                let event = match response {
                    Ok(view) => json!({"kind":"result","view":view}),
                    Err(e) => json!({"kind":"result","error":e,"view":controller.snapshot()}),
                };
                let _ = worker_events.send(event);
            }
        });
        let instance = GetModuleHandleW(null());
        let class = wide("MixtapeDJTaskWindow");
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(procedure);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        // Read the shared icon resource from this tool's own EXE. The resource
        // compiler gives each independent tool its B icon, with no file lookup.
        wc.hIcon = LoadIconW(instance, 200usize as *const u16);
        if wc.hIcon.is_null() {
            return Err("应用图标资源缺失，请重新核对运行包".into());
        }
        // Match the page even before WebView2 paints or while its child resizes.
        // A null class brush leaves newly exposed client pixels unpainted.
        let background = CreateSolidBrush(0x00271d17);
        wc.hbrBackground = background;
        RegisterClassW(&wc);
        let caption = wide(tool.title());
        let (width, height, min_size): (i32, i32, (f64, f64)) = match tool {
            Tool::Toolbox => (1280, 820, (1024.0, 700.0)),
            _ => (1180, 760, (860.0, 640.0)),
        };
        let scaled = |value: i32, dpi: u32| (f64::from(value) * f64::from(dpi) / 96.0) as i32;
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            caption.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err("无法创建应用窗口".into());
        }
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut initial = RECT {
            left: 0,
            top: 0,
            right: scaled(width, dpi),
            bottom: scaled(height, dpi),
        };
        AdjustWindowRectExForDpi(&mut initial, WS_OVERLAPPEDWINDOW, 0, 0, dpi);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            initial.right - initial.left,
            initial.bottom - initial.top,
            SWP_NOMOVE | SWP_NOZORDER,
        );
        let mut app = Box::new(App {
            web: None,
            tx,
            rx,
            cancel,
            sequence: 0,
            busy: false,
            results_dir: None,
            data_root: data_root.clone(),
            min_size,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app.as_mut() as *mut _ as isize);
        let pointer = app.as_mut() as *mut App as usize;
        let ready = events.clone();
        let page_ready = AtomicBool::new(false);
        startup_event(&startup_log, "webview_build_start");
        let navigation_log=startup_log.clone();
        let page_log=startup_log.clone();
        let drop_log=startup_log.clone();
        let drop_pointer=pointer;
        let initial_html_navigation=Arc::new(AtomicBool::new(true));
        let navigation_gate=initial_html_navigation.clone();
        let page_gate=initial_html_navigation.clone();
        let built = WebViewBuilder::new_with_web_context(&mut web_context)
            .with_background_color((23, 29, 39, 255))
            .with_html(html(tool))
            .with_navigation_handler(move |url| {
                let allow=allow_local_navigation(&url, &navigation_gate);
                startup_event(&navigation_log, if allow { "navigation_allowed" } else { "navigation_rejected" });
                allow
            })
            // 拖入文件/文件夹由宿主接管（WebView2 会因此关闭它自己的拖放），
            // 所以这里拿到的是真实路径：文件夹会被展开成音乐文件后再加入清单。
            .with_drag_drop_handler(move |event| {
                if let wry::DragDropEvent::Drop { paths, .. } = event {
                    let app = &mut *(drop_pointer as *mut App);
                    startup_event(&drop_log, "drag_drop_received");
                    if app.busy {
                        app.deliver(json!({"kind":"notice","message":"正在处理上一件事；等它结束后再把文件拖进来。"}));
                        return false;
                    }
                    let expanded = intake::expand_drop(&paths);
                    let files = expanded["files"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|row| row.as_str().map(PathBuf::from))
                        .collect::<Vec<_>>();
                    let skipped = expanded["skipped"].as_array().map_or(0, Vec::len);
                    let folders = expanded["folders"].as_array().map_or(0, Vec::len);
                    if files.is_empty() {
                        app.deliver(json!({"kind":"notice","message": if folders > 0 {
                            "这个文件夹里没有找到能处理的音乐文件；加密歌曲和常见音乐格式都可以直接拖入。"
                        } else {
                            "拖进来的内容里没有音乐文件；加密歌曲和常见音乐格式都可以直接拖入。"
                        }}));
                        return false;
                    }
                    let mut message = format!("已把拖入的 {} 首音乐加入本次清单；原文件没有改动。", files.len());
                    if skipped > 0 {
                        message.push_str(&format!("另有 {skipped} 个不是音乐文件，已跳过。"));
                    }
                    app.cancel.store(false, Ordering::SeqCst);
                    app.busy = true;
                    let _ = app.tx.send(Action::AddFiles { paths: files });
                    app.deliver(json!({"kind":"progress","message":message}));
                }
                false
            })
            .with_devtools(false)
            .with_on_page_load_handler(move |event, _| {
                startup_event(&page_log, if matches!(event, wry::PageLoadEvent::Finished) { "page_load_finished" } else { "page_load_started" });
                if matches!(event, wry::PageLoadEvent::Finished)
                    && !page_ready.swap(true, Ordering::SeqCst)
                {
                    page_gate.store(false, Ordering::SeqCst);
                    let _ = ready.send(json!({"kind":"ready"}));
                }
            })
            .with_ipc_handler(move |request| {
                let app = &mut *(pointer as *mut App);
                let raw = request.body();
                if raw.len() > 65536 {
                    return;
                }
                let value = match serde_json::from_str::<Value>(raw) {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let action = value["action"].as_str().unwrap_or("");
                if app.busy && action != "cancel" {
                    return;
                }
                if action == "cancel" {
                    app.cancel.store(true, Ordering::SeqCst);
                    return;
                }
                // 「关于」页的两个本地入口：打开运行数据（日志）目录、打开随发行包
                // 的第三方许可文本。只做 ShellExecute，不读不写任何用户资料。
                if action == "open_logs" {
                    if app.data_root.is_dir() {
                        let operation = wide("open");
                        let target = wide(&app.data_root.to_string_lossy());
                        ShellExecuteW(hwnd, operation.as_ptr(), target.as_ptr(), null(), null(), SW_SHOWNORMAL);
                    }
                    return;
                }
                if action == "open_notices" {
                    let notices = std::env::current_exe()
                        .ok()
                        .and_then(|exe| exe.parent().map(Path::to_owned))
                        .map(|dir| {
                            ["THIRD_PARTY_NOTICES.md", "THIRD_PARTY_LICENSES.txt", "LICENSE"]
                                .iter()
                                .map(|name| dir.join(name))
                                .find(|path| path.is_file())
                        })
                        .flatten();
                    match notices {
                        Some(path) => {
                            let operation = wide("open");
                            let target = wide(&path.to_string_lossy());
                            ShellExecuteW(hwnd, operation.as_ptr(), target.as_ptr(), null(), null(), SW_SHOWNORMAL);
                        }
                        None => app.deliver(json!({"kind":"notice","message":"这个运行包里没有找到第三方许可文本（THIRD_PARTY_NOTICES.md / THIRD_PARTY_LICENSES.txt）。请从完整发行包根目录打开它；这里看到的内嵌文本不受影响。"})),
                    }
                    return;
                }
                if action == "open_results" {
                    if let Some(path) = &app.results_dir {
                        if huaidj_identity_cover::source_index::no_links(path).is_ok()
                            && path.is_dir()
                        {
                            let operation = wide("open");
                            let target = wide(&path.to_string_lossy());
                            ShellExecuteW(
                                hwnd,
                                operation.as_ptr(),
                                target.as_ptr(),
                                null(),
                                null(),
                                SW_SHOWNORMAL,
                            );
                        }
                    }
                    return;
                }
                let parsed = match action {
                    "pick_files" => {
                        let paths = pick_files(hwnd);
                        if paths.is_empty() {
                            return;
                        }
                        Ok(Action::AddFiles { paths })
                    }
                    "pick_output" => {
                        let Some(path) = pick_output(hwnd) else {
                            return;
                        };
                        Ok(Action::SetOutput { path })
                    }
                    "pick_key_file" | "pick_key_database" => {
                        let kind=if action=="pick_key_file"{provided_keys::Kind::File}else{provided_keys::Kind::Database};
                        let Some(path)=pick_key(hwnd,kind)else{return;};Ok(Action::SetKey{kind,path})
                    }
                    "intake_add_folder" => {
                        let Some(path) = pick_source_folder(hwnd) else {
                            return;
                        };
                        Ok(Action::IntakeAddFolder { path })
                    }
                    // Q30：选导入集之后立刻只读读一遍清单；不解引用，不写任何音乐/曲库。
                    "rb_import_pick_folder" => {
                        let Some(path) = pick_import_folder(hwnd) else {
                            return;
                        };
                        Ok(Action::RbImportSelect { path })
                    }
                    "add_files" | "set_output" | "bind_library" | "set_key" => {
                        Err("来源和保存位置必须通过本地选择器或已核验的读取流程确认".into())
                    }
                    _ => serde_json::from_value::<Action>(value)
                        .map_err(|_| "不支持这个操作".to_owned()),
                };
                match parsed {
                    Ok(v) => {
                        app.cancel.store(false, Ordering::SeqCst);
                        app.busy = true;
                        let _ = app.tx.send(v);
                    }
                    Err(e) => app.deliver(json!({"kind":"result","error":e})),
                }
            })
            .build_as_child(&Parent(hwnd));
        let web = match built {
            Ok(web) => web,
            Err(e) => {
                let raw = e.to_string();
                let failure = classify_webview_error(&raw);
                if failure == WebviewFailure::AlreadyRunning {
                    startup_event(&startup_log, "already_running");
                    // 已经有一个在跑：把它带到前面，本次安静退出（退出码 0，不当成错误）。
                    if focus_existing_window(tool) {
                        return Ok(());
                    }
                }
                startup_event(&startup_log, "webview_failed");
                return Err(webview_failure_text(failure, &raw));
            }
        };
        startup_event(&startup_log, "webview_built");
        let mut client: RECT = zeroed();
        GetClientRect(hwnd, &mut client);
        web.set_bounds(wry::Rect {
            position: PhysicalPosition::new(0, 0).into(),
            size: PhysicalSize::new(
                (client.right - client.left).max(1) as u32,
                (client.bottom - client.top).max(1) as u32,
            )
            .into(),
        })
        .map_err(|e| e.to_string())?;
        app.web = Some(web);
        startup_event(&startup_log, "webview_bounds_set");
        SetTimer(hwnd, 1, 60, None);
        ShowWindow(hwnd, SW_SHOW);
        startup_event(&startup_log, "window_shown");
        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        KillTimer(hwnd, 1);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(app);
        if UnregisterClassW(class.as_ptr(), instance) != 0 && !background.is_null() {
            DeleteObject(background);
        }
        CoUninitialize();
        Ok(())
    }
}

#[cfg(test)]
mod webview_failure_tests {
    use super::*;

    #[test]
    fn busy_hresult_is_reported_as_an_existing_instance() {
        let raw = "WebView2 error: WindowsError(Error { code: HRESULT(0x800700AA), message: \"请求的资源在使用中。\" })";
        assert_eq!(classify_webview_error(raw), WebviewFailure::AlreadyRunning);
        let text = webview_failure_text(WebviewFailure::AlreadyRunning, raw);
        assert!(text.contains("已经在运行"), "{text}");
        assert!(!text.contains("WebView2"), "已有实例不该让用户去核对 WebView2：{text}");
        assert!(!text.contains("0x"), "人话里不出现 HRESULT：{text}");
    }

    #[test]
    fn missing_runtime_is_the_only_case_that_mentions_installing_webview2() {
        let raw = "WebView2 error: WindowsError(Error { code: HRESULT(0x80040154), message: \"Class not registered\" })";
        assert_eq!(classify_webview_error(raw), WebviewFailure::MissingRuntime);
        let text = webview_failure_text(WebviewFailure::MissingRuntime, raw);
        assert!(text.contains("WebView2"), "{text}");
        assert!(text.contains("http"), "缺运行时要给安装入口：{text}");
    }

    #[test]
    fn sharing_violation_and_unknown_text_are_classified_apart() {
        assert_eq!(classify_webview_error("Error: sharing violation on cache folder"), WebviewFailure::AlreadyRunning);
        assert_eq!(classify_webview_error("some unexpected failure"), WebviewFailure::Other);
        assert!(webview_failure_text(WebviewFailure::Other, "some unexpected failure").contains("技术详情"));
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    #[test]
    fn built_in_html_navigation_is_allowed_once() {
        let initial=AtomicBool::new(true);
        assert!(allow_local_navigation("data:text/html;charset=utf-8,<html>built-in</html>", &initial));
        assert!(!allow_local_navigation("data:text/html,<html>second page</html>", &initial));
    }
    #[test]
    fn other_content_cannot_consume_or_reuse_startup_permission() {
        let initial=AtomicBool::new(true);
        for url in ["https://example.com/", "file:///C:/other.html", "data:image/svg+xml,<svg/>", "data:text/htmlx,invalid", "javascript:alert(1)"] {
            assert!(!allow_local_navigation(url, &initial));
        }
        assert!(initial.load(Ordering::SeqCst));
        assert!(allow_local_navigation("data:text/html,<html>built-in</html>", &initial));
        assert!(!allow_local_navigation("https://example.com/", &initial));
    }
    #[test]
    fn completed_startup_does_not_allow_new_html_navigation() {
        let initial=AtomicBool::new(false);
        assert!(!allow_local_navigation("data:text/html;charset=utf-8,new", &initial));
        assert!(allow_local_navigation("about:blank", &initial));
    }
}
