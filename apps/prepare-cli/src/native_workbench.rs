//! Native Win32 front end; all jobs use the shared guided Rust service.
//! No hidden UI automation or production DB operation.
use huaidj_prepare_cli::desktop;
use serde_json::{json, Value};
use std::os::windows::process::CommandExt;
use std::result::Result::Ok;
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read},
    mem::{size_of, zeroed},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, Sender},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Gdi::*, GdiPlus::*},
    System::{Com::*, LibraryLoader::GetModuleHandleW},
    UI::{
        Controls::{Dialogs::*, *},
        HiDpi::*,
        Input::KeyboardAndMouse::EnableWindow,
        Shell::*,
        WindowsAndMessaging::*,
    },
};
const FLOW: i32 = 100;
const ADD: i32 = 101;
const FOLDER: i32 = 102;
const LIBRARY: i32 = 103;
const HEALTH: i32 = 104;
const SAVED: i32 = 105;
const CURRENTLIB: i32 = 106;
const DEST: i32 = 110;
const PICKDEST: i32 = 111;
const PRESET: i32 = 112;
const TITLE: i32 = 113;
const ARTIST: i32 = 114;
const ALBUM: i32 = 115;
const GENRE: i32 = 116;
const COMMENT: i32 = 117;
const ART: i32 = 118;
const ARTFILE: i32 = 119;
const LEARN: i32 = 120;
const CONTEXT: i32 = 121;
const REVIEW: i32 = 122;
const ROLE: i32 = 123;
const FILTER: i32 = 124;
const LIST: i32 = 125;
const DETAIL: i32 = 126;
const IMAGE: i32 = 127;
const PLAYLIST: i32 = 128;
const USEPLAYLIST: i32 = 129;
const PREVIEW: i32 = 130;
const APPLY: i32 = 131;
const CANCEL: i32 = 132;
const STATUS: i32 = 133;
const RESUME: i32 = 134;
const SET: i32 = 135;
const COVER: i32 = 136;
const SUGGEST: i32 = 137;
const SCAN: i32 = 138;
const RESTORE: i32 = 139;
const SUMMARY: i32 = 140;
const OPEN: i32 = 141;
const CLEAR: i32 = 142;
const BAR: i32 = 143;
const PURCHASE: i32 = 144;
const REMOVE: i32 = 145;
const FRESHSCAN: i32 = 146;
const COVERCACHE: i32 = 147;
const AUDIT: i32 = 148;
const SOURCESEARCH: i32 = 149;
const SOURCEROUTE: i32 = 150;
const SOURCERECORDING: i32 = 151;
const SOURCERELEASE: i32 = 152;
const SOURCEFETCH: i32 = 153;
const SOURCEDECISION: i32 = 154;
const SOURCEREVIEW: i32 = 155;
const SOURCEIMAGE: i32 = 156;
const SOURCELOAD: i32 = 157;
const MIGRATE: i32 = 158;
const HISTORYPREVIEW: i32 = 159;
const HISTORYCANDIDATE: i32 = 160;
const QUALITY: i32 = 161;
const ORGPROFILE:i32=162;
const ORGDECISION:i32=163;
const ORGCANDIDATE:i32=164;
const ORGREVIEW:i32=165;
const ORGEXPORT:i32=166;
const VERSION:i32=167;
const TAGAUDIT:i32=168;
const TAGREVIEW:i32=169;
const TAGDECISION:i32=170;
const CONFIGUREDACTION:i32=171;
const CONFIGUREDCOVER:i32=172;
enum Event {
    Progress(PathBuf, String),
    QualityProgress(PathBuf, Result<Value,String>),
    Done(i32, Value),
    Failure(String),
}
pub fn configured_database() -> Result<PathBuf, String> {
    huaidj_rekordbox_scope::configured::configured_database().map_err(|e|e.to_string())
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
unsafe fn txt(h: HWND) -> String {
    let n = GetWindowTextLengthW(h).clamp(0, 65535);
    let mut b = vec![0; n as usize + 1];
    let n = GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32);
    String::from_utf16_lossy(&b[..n as usize])
}
unsafe fn set(h: HWND, s: &str) {
    SetWindowTextW(h, wide(s).as_ptr());
}
pub fn show_error(e: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(e).as_ptr(),
            wide("坏DJ工具箱").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
unsafe fn files(hwnd: HWND, filter: &str, multi: bool) -> Vec<PathBuf> {
    let mut b = vec![0u16; 65536];
    let f = wide(filter);
    let mut q: OPENFILENAMEW = zeroed();
    q.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    q.hwndOwner = hwnd;
    q.lpstrFilter = f.as_ptr();
    q.lpstrFile = b.as_mut_ptr();
    q.nMaxFile = b.len() as u32;
    q.Flags = OFN_EXPLORER
        | OFN_FILEMUSTEXIST
        | OFN_PATHMUSTEXIST
        | OFN_NOCHANGEDIR
        | if multi { OFN_ALLOWMULTISELECT } else { 0 };
    if GetOpenFileNameW(&mut q) == 0 {
        return vec![];
    }
    let parts: Vec<String> = b
        .split(|v| *v == 0)
        .take_while(|v| !v.is_empty())
        .map(String::from_utf16_lossy)
        .collect();
    if parts.len() == 1 {
        vec![PathBuf::from(&parts[0])]
    } else {
        parts[1..]
            .iter()
            .map(|n| Path::new(&parts[0]).join(n))
            .collect()
    }
}
unsafe fn folder(hwnd: HWND, title: &str) -> Option<PathBuf> {
    let w = wide(title);
    let q = BROWSEINFOW {
        hwndOwner: hwnd,
        lpszTitle: w.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
        ..zeroed()
    };
    let id = SHBrowseForFolderW(&q);
    if id.is_null() {
        return None;
    }
    let mut p = [0u16; 32768];
    let ok = SHGetPathFromIDListEx(id, p.as_mut_ptr(), p.len() as u32, 0);
    CoTaskMemFree(id.cast());
    if ok != 0 {
        Some(PathBuf::from(String::from_utf16_lossy(
            &p[..p.iter().position(|x| *x == 0).unwrap_or(0)],
        )))
    } else {
        None
    }
}
struct App {
    hwnd: HWND,
    h: BTreeMap<i32, HWND>,
    font: HFONT,
    dpi: u32,
    bitmap: HBITMAP,
    gdi: usize,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    busy: bool,
    start: Instant,
    active: Option<PathBuf>,
    closing: bool,
    in_handler: bool,
    progress_tick: Instant,
    progress_pending: bool,
    files: Vec<PathBuf>,
    roots: Vec<PathBuf>,
    inventory: Option<PathBuf>,
    auto_library_run: Option<PathBuf>,
    auto_library_sha: Option<String>,
    objects: Vec<Value>,
    visible: Vec<usize>,
    playlists: Vec<Value>,
    preview: Option<(PathBuf, String)>,
    session: Option<PathBuf>,
    tag_edit_key: Option<String>,
    report_dir: Option<PathBuf>,
    run: Option<PathBuf>,
    health_cache: Option<PathBuf>,
    quality_run: Option<PathBuf>,
    cover_cache: Option<PathBuf>,
    coverage_audit: Option<PathBuf>,
    artwork_root: Option<PathBuf>,
    last: Value,
    workflow_view: Value,
    source_run: Option<PathBuf>,
    source_result: Value,
    source_raw: Value,
    history_run: Option<PathBuf>,
    history_candidate: Option<(String, String)>,
    configured_task: Option<(PathBuf,PathBuf,String)>,
}
impl App {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            hwnd: null_mut(),
            h: BTreeMap::new(),
            font: null_mut(),
            dpi: 96,
            bitmap: null_mut(),
            gdi: 0,
            tx,
            rx,
            busy: false,
            start: Instant::now(),
            active: None,
            closing: false,
            in_handler: false,
            progress_tick: Instant::now(),
            progress_pending: false,
            files: vec![],
            roots: vec![],
            inventory: None,
            auto_library_run: None,
            auto_library_sha: None,
            objects: vec![],
            visible: vec![],
            playlists: vec![],
            preview: None,
            session: None,
            tag_edit_key: None,
            report_dir: None,
            run: None,
            health_cache: None,
            quality_run: None,
            cover_cache: None,
            coverage_audit: None,
            artwork_root: None,
            last: Value::Null,
            workflow_view: Value::Null,
            source_run: None,
            source_result: Value::Null,
            source_raw: Value::Null,
            history_run: None,
            history_candidate: None,
            configured_task: None,
        }
    }
    fn h(&self, id: i32) -> HWND {
        self.h.get(&id).copied().unwrap_or(null_mut())
    }
    unsafe fn add(&mut self, id: i32, class: &str, label: &str, style: u32) -> Result<(), String> {
        let h = CreateWindowExW(
            if class == "EDIT" || class == "LISTBOX" {
                WS_EX_CLIENTEDGE
            } else {
                0
            },
            wide(class).as_ptr(),
            wide(label).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            100,
            28,
            self.hwnd,
            id as usize as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        if h.is_null() {
            return Err(format!("创建控件失败: {label}"));
        }
        self.h.insert(id, h);
        Ok(())
    }
    unsafe fn init(&mut self) -> Result<(), String> {
        self.dpi = GetDpiForWindow(self.hwnd).max(96);
        let mut g = GdiplusStartupInput::default();
        g.GdiplusVersion = 1;
        g.SuppressExternalCodecs = 1;
        if GdiplusStartup(&mut self.gdi, &g, null_mut()) != 0 {
            return Err("图片预览初始化失败".into());
        }
        self.add(
            FLOW,
            "COMBOBOX",
            "业务入口",
            WS_TABSTOP | CBS_DROPDOWNLIST as u32,
        )?;
        for s in [
            "1 准备音乐 / 标签封面副本",
            "2 整理资料库 / 基础 SET",
            "3 音频健康 / 历史结果解释",
        ] {
            SendMessageW(self.h(FLOW), CB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        SendMessageW(self.h(FLOW), CB_SETCURSEL, 0, 0);
        for (id, s) in [
            (ADD, "添加文件 (&F)…"),
            (FOLDER, "添加文件夹 (&D)…"),
            (LIBRARY, "只读资料库…"),
            (HEALTH, "打开健康结果…"),
            (QUALITY, "库内质量覆盖…"),
            (MIGRATE, "迁移歌单…"),
            (SAVED, "打开已存任务…"),
            (PICKDEST, "输出位置…"),
            (ARTFILE, "选择图片…"),
            (PREVIEW, "生成准备预览 (&P)"),
            (TAGAUDIT,"标签体检（明确文件）"),
            (TAGREVIEW,"保存本曲标签决定"),
            (APPLY, "执行预览 (&A)"),
            (CANCEL, "取消 (&C)"),
            (STATUS, "回读状态"),
            (RESUME, "恢复任务"),
            (SET, "SET 复制预览"),
            (COVER, "历史缺图预览"),
            (SUGGEST, "保存整理建议"),
            (ORGPROFILE,"打开偏好 JSON…"),
            (ORGREVIEW,"保存本项核对"),
            (ORGEXPORT,"导出完整方案"),
            (SCAN, "扫描选择范围"),
            (RESTORE, "恢复隔离库"),
            (OPEN, "打开任务目录"),
            (CLEAR, "清空输入"),
            (HISTORYPREVIEW, "已复核缺图批量预览"),
            (CONFIGUREDCOVER,"执行配置库操作"),
        ] {
            self.add(id, "BUTTON", s, WS_TABSTOP | BS_PUSHBUTTON as u32)?;
        }
        self.add(TAGDECISION,"COMBOBOX","标签决定",WS_TABSTOP | CBS_DROPDOWNLIST as u32)?;
        self.add(CONFIGUREDACTION,"COMBOBOX","配置库封面",WS_TABSTOP | CBS_DROPDOWNLIST as u32)?;
        for label in ["首 1–3 预检（原库只读）","保存任务状态","完整副本干跑（可能较慢）","恢复本次隔离副本","正式发布（当前关闭）","发布门与未验收项","恢复正式事务（当前关闭）"] {SendMessageW(self.h(CONFIGUREDACTION),CB_ADDSTRING,0,wide(label).as_ptr() as isize);}
        SendMessageW(self.h(CONFIGUREDACTION),CB_SETCURSEL,0,0);
        for label in ["repair 修复已填字段","keep 原样副本","hold 暂缓"] {SendMessageW(self.h(TAGDECISION),CB_ADDSTRING,0,wide(label).as_ptr() as isize);}
        SendMessageW(self.h(TAGDECISION),CB_SETCURSEL,0,0);
        self.add(ORGDECISION,"COMBOBOX","核对决定",WS_TABSTOP | CBS_DROPDOWNLIST as u32)?;
        for label in ["accept 接受建议","reject 拒绝建议","held 暂缓","select 选择明确候选","map 缺曲人工映射","exclude 排除此位置"] {SendMessageW(self.h(ORGDECISION),CB_ADDSTRING,0,wide(label).as_ptr() as isize);}
        self.add(ORGCANDIDATE,"EDIT","",WS_TABSTOP | ES_AUTOHSCROLL as u32)?;
        SendMessageW(self.h(ORGCANDIDATE),EM_SETCUEBANNER,0,wide("明确候选 object_ref，不能默认第一项").as_ptr() as isize);
        self.add(DEST, "EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32)?;
        let runtime = std::env::current_exe().map_err(|e| e.to_string())?;
        set(
            self.h(DEST),
            &runtime
                .parent()
                .ok_or("runtime")?
                .join("HuaiDJ-Work")
                .to_string_lossy(),
        );
        self.add(
            PRESET,
            "COMBOBOX",
            "准备格式",
            WS_TABSTOP | CBS_DROPDOWNLIST as u32,
        )?;
        for (_, s) in desktop::PRESETS {
            SendMessageW(self.h(PRESET), CB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        SendMessageW(self.h(PRESET), CB_SETCURSEL, 0, 0);
        for (id, s) in [
            (TITLE, "标题（仅新副本）"),
            (ARTIST, "艺人（仅新副本）"),
            (ALBUM, "专辑（仅新副本）"),
            (VERSION, "版本（仅新副本）"),
            (GENRE, "风格（仅新副本）"),
            (COMMENT, "备注（仅新副本）"),
            (ART, "选用图片路径"),
            (CONTEXT, "使用场景，例如暖场"),
            (REVIEW, "图片复核说明（必填）"),
            (FILTER, "筛选标题、路径、状态、ID"),
        ] {
            self.add(id, "EDIT", "", WS_TABSTOP | if id==COMMENT { (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32 } else { ES_AUTOHSCROLL as u32 })?;
            SendMessageW(self.h(id), EM_SETCUEBANNER, 1, wide(s).as_ptr() as isize);
        }
        self.add(
            LEARN,
            "BUTTON",
            "参考其他曲目的手工星级",
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        )?;
        self.add(
            ROLE,
            "COMBOBOX",
            "图片用途",
            WS_TABSTOP | CBS_DROPDOWNLIST as u32,
        )?;
        for s in [
            "确认恢复与音频绑定的来源图片（不宣称正面）",
            "已人工复核正面用途（隔离库）",
        ] {
            SendMessageW(self.h(ROLE), CB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        SendMessageW(self.h(ROLE), CB_SETCURSEL, 0, 0);
        self.add(
            LIST,
            "LISTBOX",
            "选择曲目",
            WS_TABSTOP
                | WS_VSCROLL
                | WS_HSCROLL
                | LBS_NOTIFY as u32
                | LBS_EXTENDEDSEL as u32
                | LBS_NOINTEGRALHEIGHT as u32,
        )?;
        SendMessageW(self.h(LIST), LB_SETHORIZONTALEXTENT, 1600, 0);
        self.add(
            DETAIL,
            "EDIT",
            "选择曲目查看手工字段、来源、错误和下一步。",
            WS_TABSTOP | WS_VSCROLL | ES_MULTILINE as u32 | ES_READONLY as u32,
        )?;
        self.add(IMAGE, "STATIC", "", 0x0000000e | 0x00000200)?;
        self.add(
            PLAYLIST,
            "COMBOBOX",
            "精确播放列表 ID",
            WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
        )?;
        self.add(
            USEPLAYLIST,
            "BUTTON",
            "使用整个播放列表顺序（保留重复）",
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        )?;
        self.add(
            SUMMARY,
            "EDIT",
            "选择文件或资料库开始。任务结果、原件保护和未知事项会显示在这里。",
            WS_TABSTOP | WS_VSCROLL | ES_MULTILINE as u32 | ES_READONLY as u32,
        )?;
        self.add(BAR, "msctls_progress32", "", PBS_MARQUEE)?;
        self.add(
            PURCHASE,
            "BUTTON",
            "采购核对（仅检索）",
            WS_TABSTOP | BS_PUSHBUTTON as u32,
        )?;
        self.add(
            CURRENTLIB,
            "BUTTON",
            "当前库只读快照",
            WS_TABSTOP | BS_PUSHBUTTON as u32,
        )?;
        self.add(
            REMOVE,
            "BUTTON",
            "移除队列选择",
            WS_TABSTOP | BS_PUSHBUTTON as u32,
        )?;
        self.add(
            FRESHSCAN,
            "BUTTON",
            "只对选择范围重新扫描（不使用缓存）",
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        )?;
        self.add(
            COVERCACHE,
            "BUTTON",
            "已绑定封面缓存…",
            WS_TABSTOP | BS_PUSHBUTTON as u32,
        )?;
        self.add(
            AUDIT,
            "BUTTON",
            "覆盖审计队列…",
            WS_TABSTOP | BS_PUSHBUTTON as u32,
        )?;
        for (id, label) in [
            (TITLE, "标题"),
            (ARTIST, "艺人"),
            (ALBUM, "专辑"),
            (VERSION,"版本"),
            (GENRE, "风格"),
            (COMMENT, "备注"),
            (CONTEXT, "使用场景"),
            (REVIEW, "图片复核"),
            (FILTER, "筛选"),
        ] {
            self.add(id + 1000, "STATIC", label, 0)?;
        }
        for (id, label) in [
            (SOURCESEARCH, "公共来源检索"),
            (SOURCEFETCH, "载入发行 / 获取图片"),
            (SOURCEREVIEW, "保存复核/生成隔离预览"),
            (SOURCELOAD, "读取来源任务…"),
        ] {
            self.add(id, "BUTTON", label, WS_TABSTOP | BS_PUSHBUTTON as u32)?;
        }
        for id in [
            SOURCEROUTE,
            SOURCERECORDING,
            SOURCERELEASE,
            SOURCEDECISION,
            SOURCEIMAGE,
            HISTORYCANDIDATE,
        ] {
            self.add(
                id,
                "COMBOBOX",
                "",
                WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
            )?;
        }
        for (id, values) in [
            (
                SOURCEROUTE,
                vec!["离线缓存", "直连（公开标题/艺人）", "当前静态代理"],
            ),
            (
                SOURCEDECISION,
                vec![
                    "unknown：身份未知，不关联",
                    "correct：已人工核对录音/发行/图片",
                    "wrong：错误候选，不关联",
                    "held：待补证据，不关联",
                ],
            ),
        ] {
            for value in values {
                SendMessageW(self.h(id), CB_ADDSTRING, 0, wide(value).as_ptr() as isize);
            }
            SendMessageW(self.h(id), CB_SETCURSEL, 0, 0);
        }
        self.make_font();
        self.flow();
        SetTimer(self.hwnd, 1, 200, None);
        // Read the configured library in the existing background worker. A
        // closed-library refusal is retained; never retry or scan automatically.
        if configured_database().is_ok() {
            SendMessageW(self.h(FLOW), CB_SETCURSEL, 1, 0);
            self.flow();
            if let Err(e)=self.command(CURRENTLIB) {set(self.h(SUMMARY),&format!("自动读取曲库暂未完成：{e}。仍可添加本地音乐。"));}
        }
        Ok(())
    }
    unsafe fn make_font(&mut self) {
        if !self.font.is_null() {
            DeleteObject(self.font);
        }
        self.font = CreateFontW(
            -((11 * self.dpi / 72) as i32),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            wide("Microsoft YaHei UI").as_ptr(),
        );
        for h in self.h.values() {
            SendMessageW(*h, WM_SETFONT, self.font as usize, 1);
        }
    }
    unsafe fn move_to(&self, id: i32, x: i32, y: i32, w: i32, h: i32) {
        let d = self.dpi as i32;
        MoveWindow(
            self.h(id),
            x * d / 96,
            y * d / 96,
            w * d / 96,
            h * d / 96,
            1,
        );
    }
    unsafe fn layout(&self) {
        let mut r: RECT = zeroed();
        GetClientRect(self.hwnd, &mut r);
        let w = r.right * 96 / self.dpi as i32;
        let height = r.bottom * 96 / self.dpi as i32;
        self.move_to(FLOW, 12, 10, 300, 260);
        self.move_to(ADD, 320, 10, 120, 30);
        self.move_to(FOLDER, 448, 10, 135, 30);
        self.move_to(CLEAR, 590, 10, 90, 30);
        self.move_to(SAVED, w - 155, 10, 143, 30);
        self.move_to(LIBRARY, 12, 50, 130, 30);
        self.move_to(HEALTH, 150, 50, 155, 30);
        self.move_to(QUALITY, 315, 50, 160, 30);
        let quality_flow=SendMessageW(self.h(FLOW),CB_GETCURSEL,0,0)==2;
        self.move_to(DEST, if quality_flow{485}else{315}, 50, w-if quality_flow{635}else{465}, 30);
        self.move_to(PICKDEST, w - 142, 50, 130, 30);
        self.move_to(CURRENTLIB, 150, 50, 155, 30);
        self.move_to(PRESET, 12, 90, 230, 240);
        self.move_to(TITLE + 1000, 250, 95, 42, 22);
        self.move_to(TITLE, 295, 90, 125, 30);
        self.move_to(ARTIST + 1000, 428, 95, 42, 22);
        self.move_to(ARTIST, 473, 90, 125, 30);
        self.move_to(ALBUM + 1000, 606, 95, 42, 22);
        self.move_to(ALBUM, 651, 90, w - 663, 30);
        self.move_to(GENRE + 1000, 12, 135, 42, 22);
        self.move_to(GENRE, 57, 130, 125, 30);
        self.move_to(COMMENT + 1000, 190, 135, 42, 22);
        self.move_to(COMMENT, 235, 130, 195, 30);
        self.move_to(ART, 438, 130, w - 588, 30);
        self.move_to(ARTFILE, w - 142, 130, 130, 30);
        self.move_to(LEARN, 12, 90, 240, 30);
        self.move_to(CONTEXT + 1000, 260, 95, 74, 22);
        self.move_to(
            CONTEXT,
            336,
            90,
            if SendMessageW(self.h(FLOW), CB_GETCURSEL, 0, 0) == 1 {
                w - 565
            } else {
                w - 348
            },
            30,
        );
        self.move_to(PLAYLIST, 12, 130, 270, 300);
        self.move_to(USEPLAYLIST, 290, 130, w - 472, 30);
        self.move_to(MIGRATE, w - 170, 130, 158, 30);
        self.move_to(REVIEW + 1000, 12, 175, 74, 22);
        self.move_to(REVIEW, 88, 170, w - 471, 30);
        self.move_to(ROLE, w - 375, 170, 363, 200);
        self.move_to(FILTER + 1000, 12, 215, 42, 22);
        self.move_to(FILTER, 57, 210, w - 215, 30);
        self.move_to(REMOVE, w - 150, 210, 138, 30);
        let body = (height - 535).max(80);
        let left = (w - 360).max(420);
        self.move_to(LIST, 12, 250, left - 20, body);
        let detail_height = (body - 100).max(35).min(body);
        let image_size = (body - detail_height).min(120);
        self.move_to(DETAIL, left, 250, w - left - 12, detail_height);
        self.move_to(IMAGE, left, 250 + detail_height, image_size, image_size);
        let y = 250 + body + 8;
        self.move_to(PREVIEW, 12, y, 185, 32);
        self.move_to(SUGGEST, 12, y, 160, 32);
        self.move_to(SCAN, 12, y, 180, 32);
        self.move_to(COVER, 205, y, 150, 32);
        self.move_to(SET, 205, y, 150, 32);
        self.move_to(APPLY, 365, y, 150, 32);
        self.move_to(CANCEL, 525, y, 100, 32);
        self.move_to(STATUS, 635, y, 110, 32);
        self.move_to(RESUME, 12, y + 40, 130, 30);
        self.move_to(RESTORE, 150, y + 40, 130, 30);
        self.move_to(OPEN, 288, y + 40, 150, 30);
        self.move_to(COVERCACHE, 450, y + 40, 150, 30);
        self.move_to(AUDIT, 610, y + 40, 140, 30);
        self.move_to(BAR, 758, y + 43, w - 770, 22);
        self.move_to(PURCHASE, w - 215, 90, 203, 30);
        self.move_to(ORGPROFILE,w-215,90,203,30);
        self.move_to(ORGDECISION,12,y+120,180,240);
        self.move_to(ORGCANDIDATE,200,y+120,(w-540).max(200),30);
        self.move_to(ORGREVIEW,w-332,y+120,150,30);
        self.move_to(ORGEXPORT,w-174,y+120,162,30);
        self.move_to(FRESHSCAN, 12, 130, w - 24, 30);
        self.move_to(SOURCESEARCH, 12, y + 80, 135, 30);
        self.move_to(TAGAUDIT,12,y+80,170,30);
        self.move_to(TAGREVIEW,190,y+80,170,30);
        self.move_to(TAGDECISION,368,y+80,190,220);
        self.move_to(VERSION+1000,566,y+85,42,22);
        self.move_to(VERSION,612,y+80,(w-624).max(160),30);
        self.move_to(SOURCEROUTE, 155, y + 80, 180, 240);
        let remaining = (w - 529).max(260);
        let recording_width = remaining / 2;
        self.move_to(SOURCERECORDING, 343, y + 80, recording_width, 300);
        self.move_to(
            SOURCERELEASE,
            351 + recording_width,
            y + 80,
            remaining - recording_width - 8,
            300,
        );
        self.move_to(SOURCEFETCH, w - 170, y + 80, 158, 30);
        self.move_to(SOURCELOAD, 12, y + 120, 135, 30);
        self.move_to(SOURCEIMAGE, 155, y + 120, 180, 240);
        self.move_to(SOURCEDECISION, 343, y + 120, (w - 593).max(180), 250);
        self.move_to(SOURCEREVIEW, w - 242, y + 120, 230, 30);
        self.move_to(SUMMARY, 12, y + 160, w - 24, 110);
        if SendMessageW(self.h(FLOW), CB_GETCURSEL, 0, 0) == 1 {
            self.move_to(PREVIEW, 450, y + 40, 150, 30);
            self.move_to(HISTORYPREVIEW, 12, y + 160, 230, 30);
            self.move_to(HISTORYCANDIDATE, 250, y + 160, w - 262, 240);
            self.move_to(CONFIGUREDACTION,12,y+198,300,250);
            self.move_to(CONFIGUREDCOVER,320,y+198,180,30);
            self.move_to(SUMMARY, 12, y + 236, w - 24, 34);
        }
    }
    unsafe fn flow(&mut self) {
        let f = SendMessageW(self.h(FLOW), CB_GETCURSEL, 0, 0);
        for id in [PRESET, TITLE, ARTIST, ALBUM, GENRE, COMMENT, VERSION, TAGAUDIT, TAGREVIEW, TAGDECISION, ART, ARTFILE] {
            ShowWindow(self.h(id), if f == 0 { SW_SHOW } else { SW_HIDE });
        }
        ShowWindow(
            self.h(PREVIEW),
            if f == 0 || f == 1 { SW_SHOW } else { SW_HIDE },
        );
        set(
            self.h(PREVIEW),
            if f == 1 {
                "保存选曲 → 标签/格式准备 (&P)"
            } else {
                "生成准备预览 (&P)"
            },
        );
        for id in [TITLE, ARTIST, ALBUM, GENRE, COMMENT, VERSION] {
            ShowWindow(self.h(id + 1000), if f == 0 { SW_SHOW } else { SW_HIDE });
        }
        for id in [
            LEARN,
            CONTEXT,
            PLAYLIST,
            USEPLAYLIST,
            MIGRATE,
            SUGGEST,
            SET,
            PURCHASE,
        ] {
            ShowWindow(self.h(id), if f == 1 { SW_SHOW } else { SW_HIDE });
        }
        ShowWindow(
            self.h(CONTEXT + 1000),
            if f == 1 { SW_SHOW } else { SW_HIDE },
        );
        for id in [SCAN, HEALTH, QUALITY, FRESHSCAN] {
            ShowWindow(self.h(id), if f == 2 { SW_SHOW } else { SW_HIDE });
        }
        for id in [PLAYLIST,USEPLAYLIST] {ShowWindow(self.h(id),if f==1 || (f==2 && self.quality_run.is_some()){SW_SHOW}else{SW_HIDE});}
        set(self.h(USEPLAYLIST),if self.quality_run.is_some() || self.history_run.is_some(){"执行所选全库/歌单范围（未勾选仅选曲）"}else{"使用整个播放列表顺序（保留重复）"});
        ShowWindow(self.h(CURRENTLIB), if f != 2 { SW_SHOW } else { SW_HIDE });
        ShowWindow(self.h(COVER), if f == 0 { SW_SHOW } else { SW_HIDE });
        ShowWindow(self.h(COVERCACHE), if f == 0 { SW_SHOW } else { SW_HIDE });
        ShowWindow(
            self.h(AUDIT),
            if f == 0 || f == 1 { SW_SHOW } else { SW_HIDE },
        );
        for id in [
            SOURCESEARCH,
            SOURCEROUTE,
            SOURCERECORDING,
            SOURCERELEASE,
            SOURCEFETCH,
            SOURCEDECISION,
            SOURCEREVIEW,
            SOURCEIMAGE,
            SOURCELOAD,
            HISTORYPREVIEW,
            HISTORYCANDIDATE,
        ] {
            ShowWindow(self.h(id), if f == 1 { SW_SHOW } else { SW_HIDE });
        }
        self.layout();
        self.controls_enabled();
    }
    unsafe fn controls_enabled(&self) {
        for (id, h) in &self.h {
            if !matches!(*id, CANCEL | SUMMARY | BAR | DETAIL | IMAGE | LIST | FILTER) {
                EnableWindow(*h, (!self.busy) as i32);
            }
        }
        let organizing=self.session.as_ref().is_some_and(|p|p.join("organization-session.json").is_file());
        if SendMessageW(self.h(FLOW),CB_GETCURSEL,0,0)==0 {ShowWindow(self.h(SET),SW_SHOW);}
        let tagging=self.session.as_ref().is_some_and(|p|p.join("tag-session.json").is_file());
        EnableWindow(self.h(TAGREVIEW),(!self.busy && tagging)as i32);
        let second=SendMessageW(self.h(FLOW),CB_GETCURSEL,0,0)==1;
        for id in [CONFIGUREDACTION,CONFIGUREDCOVER] {ShowWindow(self.h(id),if second{SW_SHOW}else{SW_HIDE});}
        ShowWindow(self.h(ORGPROFILE),if second{SW_SHOW}else{SW_HIDE});
        ShowWindow(self.h(PURCHASE),SW_HIDE);
        for id in [ORGDECISION,ORGCANDIDATE,ORGREVIEW,ORGEXPORT] {ShowWindow(self.h(id),if second && organizing{SW_SHOW}else{SW_HIDE});EnableWindow(self.h(id),(!self.busy && organizing && self.last["status"]!="cancelled")as i32);}
        for id in [SOURCELOAD,SOURCEIMAGE,SOURCEDECISION,SOURCEREVIEW] {ShowWindow(self.h(id),if second && !organizing{SW_SHOW}else{SW_HIDE});}
        EnableWindow(self.h(CANCEL), (self.busy || organizing || tagging || self.quality_run.is_some() || self.preview.is_some()) as i32);
        EnableWindow(
            self.h(SET),
            (!self.busy
                && self
                    .run
                    .as_ref()
                    .is_some_and(|p| p.join("batch-result.json").is_file())) as i32,
        );
        EnableWindow(
            self.h(APPLY),
            (!self.busy
                && self
                    .preview
                    .as_ref()
                    .is_some_and(|(p, _)| !p.join("execution.json").exists())) as i32,
        );
        let control = self
            .session
            .as_deref()
            .map(desktop::read_session_actions)
            .unwrap_or_default();
        for (id, enabled) in [
            (STATUS, control.status),
            (RESUME, control.resume),
            (RESTORE, control.restore),
        ] {
            EnableWindow(self.h(id), (!self.busy && enabled) as i32);
        }
        EnableWindow(
            self.h(SOURCEFETCH),
            (!self.busy
                && self.source_run.is_some()
                && self.source_result["status"] != "refusal"
                && self.source_result["saved_failure"]["status"] != "refusal"
                && self.source_result["recordings"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|r| r["metadata_state"] != "unresolved")))
                as i32,
        );
        EnableWindow(
            self.h(SOURCEREVIEW),
            (!self.busy
                && (self.history_run.is_some() || self.source_run.is_some())) as i32,
        );
    }
    unsafe fn chosen(&self) -> Vec<usize> {
        let n = SendMessageW(self.h(LIST), LB_GETSELCOUNT, 0, 0);
        if n <= 0 {
            return vec![];
        }
        let mut p = vec![0i32; n as usize];
        let got = SendMessageW(
            self.h(LIST),
            LB_GETSELITEMS,
            n as usize,
            p.as_mut_ptr() as isize,
        );
        p.into_iter()
            .take(got.max(0) as usize)
            .filter_map(|i| self.visible.get(i as usize).copied())
            .collect()
    }
    unsafe fn refresh(&mut self) {
        let filter = txt(self.h(FILTER)).to_lowercase();
        SendMessageW(self.h(LIST), LB_RESETCONTENT, 0, 0);
        self.visible.clear();
        for (i, o) in self.objects.iter().enumerate() {
            let label = format!(
                "{} | {} | {} | {}",
                o["title"].as_str().or(o["observed_tags"]["title"].as_str()).unwrap_or("未观察标题"),
                o["artist"].as_str().or(o["observed_tags"]["artist"].as_str()).unwrap_or(""),
                o["state"]
                    .as_str()
                    .or(o["history"]["state"].as_str())
                    .or(o["cover_state"].as_str())
                    .or(o["identity_state"].as_str())
                    .unwrap_or("已选择"),
                o["track_id"].as_str().unwrap_or("")
            );
            let search = format!("{label} {} {}", o["path"], o["notes"]).to_lowercase();
            if filter.is_empty() || search.contains(&filter) {
                SendMessageW(
                    self.h(LIST),
                    LB_ADDSTRING,
                    0,
                    wide(&label).as_ptr() as isize,
                );
                self.visible.push(i);
            }
        }
    }
    unsafe fn source_route(&self) -> &'static str {
        match SendMessageW(self.h(SOURCEROUTE), CB_GETCURSEL, 0, 0) {
            1 => "direct",
            2 => "proxy",
            _ => "offline",
        }
    }
    unsafe fn source_releases(&self) {
        SendMessageW(self.h(SOURCERELEASE), CB_RESETCONTENT, 0, 0);
        let n = SendMessageW(self.h(SOURCERECORDING), CB_GETCURSEL, 0, 0);
        if let Some(releases) = self.source_result["recordings"]
            .as_array()
            .and_then(|r| r.get(n.max(0) as usize))
            .and_then(|r| r["releases"].as_array())
        {
            for release in releases {
                SendMessageW(
                    self.h(SOURCERELEASE),
                    CB_ADDSTRING,
                    0,
                    wide(&format!(
                        "{} | {} | {} | {}",
                        release["title"].as_str().unwrap_or(""),
                        release["date"].as_str().unwrap_or("未知日期"),
                        release["country"].as_str().unwrap_or("未知地区"),
                        release["id"].as_str().unwrap_or("")
                    ))
                    .as_ptr() as isize,
                );
            }
        }
        let selected = desktop::release_selection_index(&self.source_result, n);
        SendMessageW(self.h(SOURCERELEASE),CB_ADDSTRING,0,wide("载入此录音的发行列表（最多 500 项）").as_ptr() as isize);
        SendMessageW(self.h(SOURCERELEASE), CB_SETCURSEL, selected as usize, 0);
    }
    unsafe fn source_detail(&mut self) {
        set(self.h(DETAIL),&serde_json::to_string_pretty(&json!({"只读选择与元数据":self.source_result,"原始签名结果":self.source_raw,"说明":"原请求保存ID与经核验缓存仅供展示；未解析ID保持held。展示不授权获取、复核或写入；原证明不改写。verified_identifier=false。"})).unwrap_or_default().replace('\n',"\r\n"));
        let n = SendMessageW(self.h(SOURCEIMAGE), CB_GETCURSEL, 0, 0);
        let path = self.source_result["images"]
            .as_array()
            .and_then(|v| v.get(n.max(0) as usize))
            .and_then(|v| v["path"].as_str())
            .map(PathBuf::from);
        self.image(path.as_deref());
    }
    unsafe fn detail(&mut self) {
        let chosen = self.chosen();
        let Some(o) = chosen.first().and_then(|i| self.objects.get(*i)).cloned() else {
            return;
        };
        self.image(o["image"].as_str().map(Path::new));
        if o["observed_tags"].is_object() {
            let current=o["key"].as_str().map(str::to_owned);
            if current!=self.tag_edit_key {for id in [TITLE,ARTIST,ALBUM,VERSION,GENRE,COMMENT,ART,REVIEW]{set(self.h(id),"");}self.tag_edit_key=current;}
            set(self.h(DETAIL),&serde_json::to_string_pretty(&json!({"实际标签":o["observed_tags"],"保护库字段":o["protected"],"差异与拟改":o["fields"],"身份":o["identity_state"],"路径身份":o["path_identities"],"决定":o["decision"],"文件名候选":o["filename_candidate"],"封面":o["cover_before"],"路径":o["path"],"新副本实际结果":o["tag_result"],"保存歌单位置":self.last["playlist_positions"].as_array().map(|p|p.iter().filter(|r|r["tag_key"]==o["key"]).collect::<Vec<_>>()),"说明":"空白编辑框保留原字段；填写本曲变化及复核说明后保存。文件名、星级与备注不自动用于写标签。"})).unwrap_or_default().replace('\n',"\r\n"));return;
        }
        if o["quality"].is_object() {
            let explanation=format!("{}\r\n\r\n关联状态：{}\r\n{}\r\n个人星级：{}；个人备注：{}\r\n\r\n完整证据：\r\n{}",o["quality"]["summary_zh"].as_str().unwrap_or("音频检查事实未知"),o["state"].as_str().unwrap_or("unknown"),o["action"].as_str().unwrap_or(""),o["manual_rating"],o["notes"].as_str().unwrap_or(""),serde_json::to_string_pretty(&o).unwrap_or_default().replace('\n',"\r\n"));
            set(self.h(DETAIL),&explanation);return;
        }
        let v = if o["history"].is_object() {
            json!({"原始资料":o,"缺图状态":o["history"],"说明":"6条旧probe无候选与3343条索引未覆盖分别保存。选择明确本地候选可显示核验图；correct/wrong/unknown/held须填写复核。候选与复核不升级front/verified；批量预览仅收有绑定来源的correct条目。"})
        } else if o["scan"].is_object() || o["cache_review_hold"].is_string() {
            json!({"状态":o["state"],"未测原因":o["cache_review_hold"],"建议":o["action"],"路径":o["path"],"保存的内容事实":o["fact"],"解码":o["scan"]["decode_integrity"],"原始错误":o["scan"]["error"],"结构":o["scan"]["container_consistency"],"光谱线索":o["spectrum"],"编码和检查解释":o["quality"],"ID":o["track_id"],"UUID":o["uuid"],"手工星级":o["manual_rating"],"手工备注":o["notes"],"覆盖依据":o["binding"],"母带真实性":"未知","内容核验":o["current_file_cas"]})
        } else {
            json!({"核对键":o["review_key"],"核对决定":o["decision"],"核对说明":o["review_reason"],"独立建议方案":o["proposal_overlay"],"标题":o["title"],"艺人":o["artist"],"专辑":o["album"],"路径":o["path"],"ID":o["track_id"],"UUID":o["uuid"],"手工星级":o["manual_rating"],"手工备注":o["notes"],"版本":o["version"],"建议":o["suggestions"],"采购核对":o["purchase"],"APIC 标签":o["apic_label"],"图片来源":o["binding"],"候选状态":o["state"],"新音频副本":o["prepared_output"],"准备失败原因":o["prepare_error"],"原始编码事实":o["source_quality"],"输出决定":o["output_quality"],"母带/祖源":"未知；容器或位深变化不能恢复信息","歌单条目":o["migration_state"],"迁移原因":o["migration_reason"],"候选":o["migration_candidates"],"候选原始资料":o["candidate_records"],"原歌单条目":o["migration_requested"],"顺序":o["migration_ordinal"],"列表":o["migration_playlist"],"隔离库图片关联":o["new_cover_path"],"说明":o["reason"],"正式写入":"未授权"})
        };
        set(
            self.h(DETAIL),
            &serde_json::to_string_pretty(&v)
                .unwrap_or_default()
                .replace('\n', "\r\n"),
        );
        if o["history"].is_object() {
            SendMessageW(self.h(HISTORYCANDIDATE), CB_RESETCONTENT, 0, 0);
            if let Some(candidates) = o["history"]["candidates"].as_array() {
                for c in candidates {
                    SendMessageW(
                        self.h(HISTORYCANDIDATE),
                        CB_ADDSTRING,
                        0,
                        wide(&format!(
                            "{} | {} | {}",
                            c["source_id"].as_str().unwrap_or(""),
                            c["kind"].as_str().unwrap_or(""),
                            c["image_sha256"].as_str().unwrap_or("")
                        ))
                        .as_ptr() as isize,
                    );
                }
            }
            let saved = self
                .history_candidate
                .as_ref()
                .filter(|(track, _)| o["track_id"] == *track)
                .map(|(_, id)| id.as_str());
            let index = desktop::history_candidate_index(&o, saved);
            SendMessageW(self.h(HISTORYCANDIDATE), CB_SETCURSEL, index as usize, 0);
        }
    }
    unsafe fn image(&mut self, p: Option<&Path>) {
        SendMessageW(self.h(IMAGE), STM_SETIMAGE, IMAGE_BITMAP as usize, 0);
        if !self.bitmap.is_null() {
            DeleteObject(self.bitmap);
            self.bitmap = null_mut();
        }
        let Some(p) = p else {
            return;
        };
        let mut image: *mut GpBitmap = null_mut();
        if GdipCreateBitmapFromFile(wide(&p.to_string_lossy()).as_ptr(), &mut image) != 0 {
            return;
        }
        let mut thumb: *mut GpImage = null_mut();
        if GdipGetImageThumbnail(image.cast(), 120, 120, &mut thumb, 0, null_mut()) == 0 {
            GdipCreateHBITMAPFromBitmap(thumb.cast(), &mut self.bitmap, 0xffeeeeee);
            GdipDisposeImage(thumb);
        }
        GdipDisposeImage(image.cast());
        if !self.bitmap.is_null() {
            SendMessageW(
                self.h(IMAGE),
                STM_SETIMAGE,
                IMAGE_BITMAP as usize,
                self.bitmap as isize,
            );
        }
    }
    unsafe fn base(&self, op: &str, root: &Path) -> Vec<String> {
        vec![
            "guided".into(),
            op.into(),
            "--workdir".into(),
            root.to_string_lossy().into_owned(),
            "--json".into(),
        ]
    }
    unsafe fn workflow_range(&self)->Result<desktop::workflows::Range,String> {
        desktop::workflows::range(SendMessageW(self.h(USEPLAYLIST),BM_GETCHECK,0,0)==BST_CHECKED as isize,&self.playlists,SendMessageW(self.h(PLAYLIST),CB_GETCURSEL,0,0))
    }
    unsafe fn workflow_execution(&self,cover:bool)->Result<Vec<String>,String> {
        desktop::workflows::execution_args(&self.workflow_view,&self.workflow_range()?,&self.objects,&self.chosen(),!txt(self.h(FILTER)).trim().is_empty(),cover)
    }
    unsafe fn change_workflow_scope(&mut self)->Result<(),String> {
        if self.history_run.is_none() && self.quality_run.is_none() {
            if let Some(run)=self.auto_library_run.clone() {
                if self.busy {return Err("请等待曲库读取完成".into());}
                let root=self.new_root()?;
                let mut args=self.base("rekordbox-scope",&root);
                args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),self.auto_library_sha.as_deref().ok_or("自动曲库快照身份缺失")?.into()]);
                args.extend(desktop::workflows::scope_args(&self.workflow_range()?));
                self.preview=None;
                return self.start(args);
            }
        }
        let Some((run,op))=self.history_run.clone().map(|r|(r,"history-scope")).or_else(||self.quality_run.clone().map(|r|(r,"quality-scope"))) else {self.refresh();return Ok(());};
        if self.busy {return Err("请等待当前任务结束后切换范围".into());}
        self.preview=None;self.run=None;self.history_candidate=None;
        self.source_result=Value::Null;self.source_run=None;
        self.image(None);
        self.refresh();self.controls_enabled();
        let mut args=self.base(op,run.parent().ok_or("范围工作根")?);
        args.extend(["--run".into(),run.to_string_lossy().into_owned()]);
        args.extend(desktop::workflows::scope_args(&self.workflow_range()?));
        self.start(args)
    }
    unsafe fn new_root(&self) -> Result<PathBuf, String> {
        let root = PathBuf::from(txt(self.h(DEST)));
        huaidj_conversion_outcome::validate_local_path(&root)?;
        huaidj_identity_cover::source_index::no_links(&root)?;
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let p = root.join(format!("job-{t}"));
        fs::create_dir(&p).map_err(|e| e.to_string())?;
        Ok(p)
    }
    unsafe fn start(&mut self, args: Vec<String>) -> Result<(), String> {
        if self.busy {
            return Err("已有任务运行，请等待或取消".into());
        }
        if args.get(1).is_some_and(|op|!op.starts_with("history") && !op.starts_with("quality") && !op.starts_with("configured") && !matches!(op.as_str(),"status"|"cancel"|"resume"|"restore"|"apply")) {
            self.workflow_view=Value::Null;self.history_run=None;self.quality_run=None;
        }
        let exe = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .parent()
            .ok_or("runtime")?
            .join("HuaiDJPrepare.exe");
        self.busy = true;
        self.active = None;
        self.start = Instant::now();
        self.controls_enabled();
        SendMessageW(self.h(BAR), PBM_SETMARQUEE, 1, 80);
        set(
            self.h(SUMMARY),
            "后台正在处理；界面保持可响应。取消会等待本次任务保存终态。",
        );
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<(i32, Value), String> {
                let mut child = Command::new(&exe)
                    .args(args)
                    .creation_flags(0x08000000)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| e.to_string())?;
                let err = child.stderr.take().ok_or("stderr")?;
                let progress = tx.clone();
                let reader = std::thread::spawn(move || {
                    for s in BufReader::new(err)
                        .lines()
                        .map_while(std::result::Result::ok)
                    {
                        if let Some(s) = s.strip_prefix("@session|") {
                            if let Some((dir, message)) = s.split_once('|') {
                                let _ = progress
                                    .send(Event::Progress(PathBuf::from(dir), message.into()));
                            }
                        }
                    }
                });
                let mut raw = vec![];
                child
                    .stdout
                    .take()
                    .ok_or("stdout")?
                    .take(64 * 1024 * 1024 + 1)
                    .read_to_end(&mut raw)
                    .map_err(|e| e.to_string())?;
                let status = child.wait().map_err(|e| e.to_string())?;
                let _ = reader.join();
                if raw.len() > 64 * 1024 * 1024 {
                    return Err("后台报告超过界面上限；保存结果仍保留".into());
                }
                let v =
                    serde_json::from_slice(&raw).map_err(|e| format!("后台结果无法解析: {e}"))?;
                Ok((status.code().unwrap_or(3), v))
            })();
            match result {
                Ok((c, v)) => {
                    let _ = tx.send(Event::Done(c, v));
                }
                Err(e) => {
                    let _ = tx.send(Event::Failure(e));
                }
            }
        });
        Ok(())
    }
    unsafe fn add_tag_scope(&self,args:&mut Vec<String>)->Result<(),String>{
        self.add_scope(args)?;
        if args.iter().any(|a|a=="--playlist-id") {
            let selected=self.chosen();if selected.is_empty(){return Err("指定播放列表后，请明确选中该列表内要准备的曲目".into());}
            for n in selected {args.extend(["--track-id".into(),self.objects[n]["track_id"].as_str().or(self.objects[n]["object_ref"].as_str()).ok_or("精确曲目身份")?.into()]);}
        }
        Ok(())
    }
    unsafe fn add_scope(&self, args: &mut Vec<String>) -> Result<(), String> {
        if let Some(ip) = &self.inventory {
            args.extend(["--inventory".into(), ip.to_string_lossy().into_owned()]);
            if SendMessageW(self.h(USEPLAYLIST), BM_GETCHECK, 0, 0) == BST_CHECKED as isize {
                let n = SendMessageW(self.h(PLAYLIST), CB_GETCURSEL, 0, 0);
                let p = self
                    .playlists
                    .get(n.max(0) as usize)
                    .ok_or("请选播放列表")?;
                args.extend([
                    "--playlist-id".into(),
                    p["id"].as_str().ok_or("playlist id")?.into(),
                ]);
            } else {
                let selected = self.chosen();
                if selected.is_empty() {
                    return Err("请选中精确库曲目，或勾选使用整个播放列表".into());
                }
                for n in selected {
                    if self.objects[n]["migration_state"]
                        .as_str()
                        .is_some_and(|s| s != "matched")
                        && !self.objects[n]["resolved_object_ref"].is_string()
                    {
                        return Err(
                            "缺失或歧义歌单条目保持待核对；只选择 matched 或已明确核对的曲目后生成准备预览"
                                .into(),
                        );
                    }
                    args.extend([
                        "--track-id".into(),
                        self.objects[n]["track_id"]
                            .as_str()
                            .or(self.objects[n]["object_ref"].as_str())
                            .ok_or("track ID")?
                            .into(),
                    ]);
                }
            }
        } else {
            let chosen = self.chosen();
            let paths: Vec<_> = if chosen.is_empty() {
                self.files.clone()
            } else {
                chosen
                    .iter()
                    .filter_map(|n| self.objects[*n]["path"].as_str().map(PathBuf::from))
                    .filter(|p| p.is_file())
                    .collect()
            };
            for p in paths {
                args.extend(["--source".into(), p.to_string_lossy().into_owned()]);
            }
            for p in &self.roots {
                args.extend(["--root".into(), p.to_string_lossy().into_owned()]);
            }
        }
        Ok(())
    }
    unsafe fn command(&mut self, id: i32) -> Result<(), String> {
        match id {
            ADD => {
                let p = files(
                    self.hwnd,
                    "音乐\0*.ncm;*.wav;*.flac;*.mp3;*.m4a;*.aac\0所有文件\0*.*\0",
                    true,
                );
                if !p.is_empty() {
                    self.clear_library();
                    SendMessageW(self.h(FLOW),CB_SETCURSEL,0,0);self.flow();
                    self.files.extend(p);
                    self.file_rows();
                }
            }
            FOLDER => {
                if let Some(p) = folder(self.hwnd, "选择明确的音乐文件夹（不会扫描整盘）")
                {
                    self.clear_library();
                    SendMessageW(self.h(FLOW),CB_SETCURSEL,0,0);self.flow();
                    self.roots.push(p);
                    self.file_rows();
                }
            }
            CLEAR => {
                self.files.clear();
                self.roots.clear();
                self.objects.clear();
                self.clear_library();
                self.refresh();
                self.preview = None;
                self.controls_enabled();
            }
            REMOVE => {
                let mut selected = self.chosen();
                selected.sort_unstable();
                for n in selected.into_iter().rev() {
                    let p = self.objects[n]["path"].as_str().map(PathBuf::from);
                    if let Some(p) = p {
                        self.files.retain(|s| s != &p);
                        self.roots.retain(|s| s != &p);
                    }
                    self.objects.remove(n);
                }
                self.preview = None;
                self.refresh();
                self.controls_enabled();
            }
            PICKDEST => {
                if let Some(p) = folder(self.hwnd, "选择新的任务输出根目录") {
                    set(self.h(DEST), &p.to_string_lossy());
                }
            }
            ARTFILE => {
                if let Some(p) = files(self.hwnd, "图片\0*.png;*.jpg;*.jpeg\0", false).first() {
                    set(self.h(ART), &p.to_string_lossy());
                    self.image(Some(p));
                }
            }
            CURRENTLIB => {
                let root = self.new_root()?;
                let mut args = self.base("rekordbox", &root);
                args.extend(["--state-root".into(),txt(self.h(DEST))]);
                self.files.clear();
                self.roots.clear();
                self.clear_library();
                self.start(args)?;
            }
            QUALITY => {
                let run=self.auto_library_run.clone().ok_or("先等待自动读取曲库完成；需要刷新时点击当前库只读快照")?;
                let root=self.new_root()?;let mut args=self.base("quality-auto",&root);
                args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),self.auto_library_sha.as_deref().ok_or("先回读曲库快照")?.into()]);
                args.extend(desktop::workflows::scope_args(&self.workflow_range()?));
                self.preview=None;self.start(args)?;
            }
            LIBRARY | HEALTH => {
                let filter = if id == LIBRARY {
                    "只读库或既有 inventory\0*.db;*.json\0"
                } else {
                    "已有 health-result\0*.json\0"
                };
                if let Some(p) = files(self.hwnd, filter, false).first() {
                    let root = self.new_root()?;
                    let mut args =
                        self.base(if id == LIBRARY { "library" } else { "health" }, &root);
                    args.extend(["--input".into(), p.to_string_lossy().into_owned()]);
                    self.files.clear();
                    self.roots.clear();
                    self.clear_library();
                    if id == HEALTH {
                        self.health_cache = Some(p.clone());
                    }
                    self.start(args)?;
                }
            }
            SAVED => {
                if let Some(p) = folder(self.hwnd, "选择已保存的预览、来源或历史台账任务目录")
                {
                    self.clear_library();self.objects.clear();self.session=None;self.run=None;
                    if p.join("rekordbox-session.json").is_file() {
                        let pin=huaidj_audio_prepare::ReadOnlyFile::open(&p.join("rekordbox-session.json"))?;pin.json()?;pin.check()?;
                        let mut args=self.base("status",p.parent().ok_or("曲库快照工作根")?);
                        args.extend(["--run".into(),p.to_string_lossy().into_owned(),"--session-sha".into(),pin.fact()["sha256"].as_str().ok_or("曲库快照 SHA")?.into()]);
                        self.preview=None;self.session=Some(p);SendMessageW(self.h(FLOW),CB_SETCURSEL,1,0);self.flow();self.start(args)?;return Ok(());
                    }
                    if p.join("configured-preview.json").is_file() || p.join("rehearsal-result.json").is_file() {
                        let file=if p.join("configured-preview.json").is_file(){p.join("configured-preview.json")}else{p.join("rehearsal-result.json")};
                        let pin=huaidj_audio_prepare::ReadOnlyFile::open(&file)?;let v=pin.json()?;pin.check()?;
                        let root=PathBuf::from(v["root"].as_str().ok_or("配置库保存任务工作根")?);
                        let sha=pin.fact()["sha256"].as_str().ok_or("task SHA")?.to_owned();
                        self.configured_task=Some((root,p,sha));
                        let (r,p,s)=self.configured_task.as_ref().unwrap();
                        let args=desktop::workflows::configured_cover_args(1,None,Some((r,p,s)),&Value::Null,&desktop::workflows::Range::Selected,&[],&[],false)?;
                        self.start(args)?;return Ok(());
                    }
                    if [
                        "history-ledger.json",
                        "history-review.json",
                        "history-source-log.json",
                    ]
                    .iter()
                    .any(|name| p.join(name).is_file())
                    {
                        let root = p.parent().ok_or("history owned root")?;
                        let mut args = self.base("status", root);
                        args.extend(["--run".into(), p.to_string_lossy().into_owned()]);
                        self.preview = None;
                        self.history_candidate = None;
                        self.start(args)?;
                        return Ok(());
                    }
                    if p.join("tag-session.json").is_file() {
                        let root=p.parent().ok_or("tag task root")?;let mut args=self.base("status",root);args.extend(["--run".into(),p.to_string_lossy().into_owned()]);self.preview=None;self.session=Some(p);self.start(args)?;return Ok(());
                    }
                    if p.join("organization-session.json").is_file() {
                        let pin=huaidj_audio_prepare::ReadOnlyFile::open(&p.join("organization-session.json"))?;let doc=pin.json()?;pin.check()?;
                        let mut args=if doc["session"]==json!(p){let root=p.parent().ok_or("organization root")?;let mut args=self.base("status",root);args.extend(["--run".into(),p.to_string_lossy().into_owned()]);args}else{let root=self.new_root()?;let mut args=self.base("organization-import",&root);args.extend(["--input".into(),p.to_string_lossy().into_owned(),"--session-sha".into(),pin.fact()["sha256"].as_str().ok_or("import SHA")?.into()]);args};
                        self.preview=None;self.session=Some(p);self.start(std::mem::take(&mut args))?;return Ok(());
                    }
                    if p.join("quality-session.json").is_file() || p.join("scan-receipt.json").is_file() {
                        let root=p.parent().ok_or("quality owned root")?;let mut args=self.base("status",root);
                        args.extend(["--run".into(),p.to_string_lossy().into_owned()]);self.session=Some(p);self.preview=None;self.start(args)?;return Ok(());
                    }
                    if p.join("source-result.json").is_file() && p.join("source-request.json").is_file() && !p.join("source-receipt.json").exists() {
                        let root=p.parent().ok_or("partial source root")?;let mut args=self.base("source-finalize",root);args.extend(["--run".into(),p.to_string_lossy().into_owned()]);self.preview=None;self.start(args)?;return Ok(());
                    }
                    if p.join("source-receipt.json").is_file() {
                        let root = self.new_root()?;
                        let mut args = self.base("status", &root);
                        args.extend(["--run".into(), p.to_string_lossy().into_owned()]);
                        self.preview = None;
                        self.start(args)?;
                        return Ok(());
                    }
                    let receipt = p.join("preview-receipt.json");
                    let pin = huaidj_audio_prepare::ReadOnlyFile::open(&receipt)?;
                    let v = pin.json()?;
                    if v["schema"] != "mixtape.guided-preview.v1" {
                        return Err("不是受支持的任务目录".into());
                    }
                    self.preview = Some((
                        p.clone(),
                        pin.fact()["sha256"].as_str().ok_or("receipt SHA")?.into(),
                    ));
                    self.session = Some(p);
                    self.run = v["output"].as_str().map(PathBuf::from);
                    self.last = v;
                    self.controls_enabled();
                    set(self.h(SUMMARY),"已读取任务目录。可回读状态、恢复或执行；后台会核验保存计划与输入。旧任务保持保留。");
                }
            }
            TAGAUDIT => {
                if !self.roots.is_empty(){return Err("标签体检仅处理明确文件或库内选曲；先清除文件夹输入".into());}
                let root=self.new_root()?;let mut args=self.base("tag-audit",&root);
                if let Some(run)=self.session.as_ref().filter(|p|p.join("organization-session.json").is_file()) {
                    let chosen=self.chosen();if chosen.is_empty(){return Err("明确选择保存歌单位置".into());}
                    args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),self.last["session_sha256"].as_str().ok_or("先回读保存歌单")?.into()]);
                    for n in chosen {args.extend(["--track-id".into(),self.objects[n]["review_key"].as_str().ok_or("保存核对键")?.into()]);}
                }else{self.add_tag_scope(&mut args)?;}
                self.preview=None;self.tag_edit_key=None;self.start(args)?;
            }
            TAGREVIEW => {
                let run=self.session.clone().filter(|p|p.join("tag-session.json").is_file()).ok_or("先打开标签体检")?;let chosen=self.chosen();if chosen.len()!=1{return Err("每次明确选择一曲保存决定，不共用字段覆盖多曲".into());}
                let root=self.new_root()?;let mut args=self.base("tag-review",&root);args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),self.last["session_sha256"].as_str().ok_or("先回读标签任务")?.into(),"--track-id".into(),self.objects[chosen[0]]["key"].as_str().ok_or("标签核对键")?.into(),"--review".into(),txt(self.h(REVIEW))]);
                let decision=match SendMessageW(self.h(TAGDECISION),CB_GETCURSEL,0,0){1=>"keep",2=>"hold",_=>"repair"};args.extend(["--decision".into(),decision.into()]);
                if decision=="repair" {for (id,k) in [(TITLE,"--title"),(ARTIST,"--artist"),(ALBUM,"--album"),(VERSION,"--version"),(GENRE,"--genre"),(COMMENT,"--comment"),(ART,"--artwork")] {let s=txt(self.h(id));if !s.is_empty(){args.extend([k.into(),s]);}}args.extend(["--role".into(),"source_image".into()]);}
                self.preview=None;self.tag_edit_key=None;self.start(args)?;
            }
            PREVIEW => {
                let root = self.new_root()?;
                if let Some(run)=self.session.clone().filter(|p|p.join("tag-session.json").is_file()) {
                    let chosen=self.chosen();if chosen.is_empty(){return Err("明确选择已保存 repair/keep 的曲目".into());}
                    let mut args=self.base("tag-preview",&root);args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),self.last["session_sha256"].as_str().ok_or("先回读标签任务")?.into()]);
                    let n=SendMessageW(self.h(PRESET),CB_GETCURSEL,0,0);
                    args.extend(["--preset".into(),desktop::PRESETS[n.clamp(0,(desktop::PRESETS.len()-1) as isize) as usize].0.into()]);
                    for n in chosen {args.extend(["--track-id".into(),self.objects[n]["key"].as_str().ok_or("标签核对键")?.into()]);}self.preview=None;self.start(args)?;return Ok(());
                }
                if let Some(run)=self.session.clone().filter(|p|p.join("organization-session.json").is_file()) {
                    let chosen=self.chosen();if chosen.is_empty(){return Err("明确选择要准备的保存条目；缺失/暂缓/排除不能准备".into());}
                    let mut args=self.base("tag-audit",&root);args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),self.last["session_sha256"].as_str().ok_or("先回读保存任务")?.into()]);
                    for n in chosen {args.extend(["--track-id".into(),self.objects[n]["review_key"].as_str().ok_or("保存核对键")?.into()]);}
                    SendMessageW(self.h(FLOW),CB_SETCURSEL,0,0);self.flow();self.preview=None;self.tag_edit_key=None;self.start(args)?;return Ok(());
                }
                if self.inventory.is_some() && SendMessageW(self.h(USEPLAYLIST),BM_GETCHECK,0,0)==BST_CHECKED as isize {
                    let mut args=self.base("tag-audit",&root);self.add_tag_scope(&mut args)?;SendMessageW(self.h(FLOW),CB_SETCURSEL,0,0);self.flow();self.preview=None;self.tag_edit_key=None;self.start(args)?;return Ok(());
                }
                let mut args = self.base("prepare", &root);
                self.add_scope(&mut args)?;
                let n = SendMessageW(self.h(PRESET), CB_GETCURSEL, 0, 0);
                let library_flow = SendMessageW(self.h(FLOW), CB_GETCURSEL, 0, 0) == 1;
                args.extend([
                    "--preset".into(),
                    if library_flow {
                        "Original".into()
                    } else {
                        desktop::PRESETS[n.clamp(0, (desktop::PRESETS.len() - 1) as isize) as usize]
                            .0
                            .into()
                    },
                ]);
                if !library_flow {
                    for (id, k) in [
                        (TITLE, "--title"),
                        (ARTIST, "--artist"),
                        (ALBUM, "--album"),
                        (VERSION,"--version"),
                        (GENRE, "--genre"),
                        (COMMENT, "--comment"),
                        (ART, "--artwork"),
                    ] {
                        let s = txt(self.h(id));
                        if !s.is_empty() {
                            args.extend([k.into(), s]);
                        }
                    }
                    let review = txt(self.h(REVIEW));
                    if !txt(self.h(ART)).is_empty() {
                        huaidj_identity_cover::review::normalize_statement(&review).map_err(
                            |_| {
                                "请查看图片来源并填写有效复核说明；占位值或仅用途标签不能作为复核"
                                    .to_string()
                            },
                        )?;
                    }
                    if !review.is_empty() {
                        args.extend(["--review".into(), review]);
                    }
                }
                self.preview = None;
                self.start(args)?;
            }
            COVERCACHE => {
                if let Some(p) =
                    files(self.hwnd, "工作台已经生成的封面绑定报告\0*.json\0", false).first()
                {
                    self.cover_cache = Some(p.clone());
                    self.preview = None;
                    self.controls_enabled();
                    set(self.h(SUMMARY),"已选择绑定缓存。历史缺图预览会核对精确 ID、UUID、音频 SHA 和图片 SHA；按标题匹配的旧缓存不自动接受。");
                }
            }
            AUDIT => {
                let run=self.auto_library_run.clone().ok_or("先等待自动读取曲库完成；需要刷新时点击当前库只读快照")?;
                let root=self.new_root()?;let mut args=self.base("history-auto",&root);
                args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),self.auto_library_sha.as_deref().ok_or("先回读曲库快照")?.into()]);
                args.extend(desktop::workflows::scope_args(&self.workflow_range()?));
                self.preview=None;self.start(args)?;
            }
            HISTORYPREVIEW => {
                let run = self
                    .history_run
                    .clone()
                    .ok_or("先读取覆盖审计并保存明确的候选复核")?;
                let mut args = self.base("history-preview", run.parent().ok_or("history root")?);
                args.extend(["--run".into(), run.to_string_lossy().into_owned()]);
                args.extend(self.workflow_execution(true)?);
                self.preview = None;
                self.start(args)?;
            }
            HISTORYCANDIDATE => {
                let run = self.history_run.clone().ok_or("先读历史缺图台账")?;
                let chosen = self.chosen();
                if chosen.len() != 1 {
                    return Err("选择一个精确缺图条目和一个明确本地候选".into());
                }
                let n = SendMessageW(self.h(HISTORYCANDIDATE), CB_GETCURSEL, 0, 0);
                if n < 0 {
                    return Err("不自动选择第一本地候选".into());
                }
                let row = &self.objects[chosen[0]];
                let candidate = row["history"]["candidates"]
                    .as_array()
                    .and_then(|c| c.get(n as usize))
                    .ok_or("history candidate")?;
                self.history_candidate = Some((
                    row["track_id"].as_str().ok_or("history trackID")?.into(),
                    candidate["source_id"].as_str().ok_or("sourceID")?.into(),
                ));
                let mut args = self.base("history-candidate", run.parent().ok_or("history root")?);
                args.extend([
                    "--run".into(),
                    run.to_string_lossy().into_owned(),
                    "--track-id".into(),
                    row["track_id"].as_str().ok_or("history trackID")?.into(),
                    "--candidate".into(),
                    candidate["source_id"].as_str().ok_or("sourceID")?.into(),
                ]);
                self.start(args)?;
            }
            COVER => {
                if self.inventory.is_none() {
                    return Err("历史缺图需要先打开只读数据库或其 inventory；按 ID 选择曲目".into());
                }
                let root = self.new_root()?;
                let mut args = self.base(
                    if self.coverage_audit.is_some() {
                        "coverage"
                    } else {
                        "cover"
                    },
                    &root,
                );
                self.add_scope(&mut args)?;
                if let Some(p) = &self.coverage_audit {
                    args.extend([
                        "--coverage-audit".into(),
                        p.to_string_lossy().into_owned(),
                        "--artwork-root".into(),
                        self.artwork_root
                            .as_ref()
                            .ok_or("artwork root")?
                            .to_string_lossy()
                            .into_owned(),
                    ]);
                } else if let Some(p) = &self.cover_cache {
                    args.extend(["--cache".into(), p.to_string_lossy().into_owned()]);
                }
                self.preview = None;
                self.start(args)?;
            }
            MIGRATE => {
                let ip = self.inventory.clone().ok_or("先打开只读库再迁移歌单")?;
                if let Some(p) = files(
                    self.hwnd,
                    "歌单 M3U/CSV/XML/JSON\0*.m3u;*.m3u8;*.csv;*.xml;*.json\0",
                    false,
                )
                .first()
                {
                    let root = self.new_root()?;
                    let mut args = self.base("migrate", &root);
                    args.extend([
                        "--inventory".into(),
                        ip.to_string_lossy().into_owned(),
                        "--input".into(),
                        p.to_string_lossy().into_owned(),
                    ]);
                    self.preview = None;
                    self.start(args)?;
                }
            }
            SOURCESEARCH => {
                self.history_candidate = None;
                if self.inventory.is_none() {
                    return Err(
                        "公共来源需要先打开只读库并选择一个精确曲目；不会联网发送路径/备注/音频"
                            .into(),
                    );
                }
                if let Some(run) = self.history_run.clone() {
                    let mut args = self.base("history-source-batch", run.parent().ok_or("history root")?);
                    args.extend([
                        "--run".into(),
                        run.to_string_lossy().into_owned(),
                        "--route".into(),
                        self.source_route().into(),
                    ]);
                    args.extend(self.workflow_execution(true)?);
                    self.preview = None;
                    self.start(args)?;
                    return Ok(());
                }
                if self.chosen().len()!=1 {return Err("普通来源入口须选择一曲；批量检索请先读覆盖审计和选择歌单范围".into());}
                let root = self.new_root()?;
                let mut args = self.base("source", &root);
                args.extend([
                    "--inventory".into(),
                    self.inventory
                        .as_ref()
                        .ok_or("inventory")?
                        .to_string_lossy()
                        .into_owned(),
                    "--track-id".into(),
                    self.objects[self.chosen()[0]]["track_id"]
                        .as_str()
                        .ok_or("track id")?
                        .into(),
                    "--route".into(),
                    self.source_route().into(),
                ]);
                self.preview = None;
                self.start(args)?;
            }
            SOURCEFETCH => {
                self.history_candidate = None;
                let dir = self.source_run.as_ref().ok_or("请先检索公共来源")?;
                let root = dir.parent().ok_or("source root")?;
                let n = SendMessageW(self.h(SOURCERECORDING), CB_GETCURSEL, 0, 0);
                if n < 0 {
                    return Err("保存的录音未在候选中；请明确选择录音，不自动替换".into());
                }
                let r = self.source_result["recordings"]
                    .as_array()
                    .and_then(|v| v.get(n.max(0) as usize))
                    .ok_or("请选择录音")?;
                let m = SendMessageW(self.h(SOURCERELEASE), CB_GETCURSEL, 0, 0);
                let release = r["releases"]
                    .as_array()
                    .and_then(|v| if m>=0 {v.get(m as usize)} else {None});
                let mut args = self.base("source", root);
                args.extend([
                    "--run".into(),
                    dir.to_string_lossy().into_owned(),
                    "--recording".into(),
                    r["recording_id"].as_str().ok_or("recording id")?.into(),
                    "--route".into(),
                    self.source_route().into(),
                ]);
                if let Some(release)=release {args.extend(["--release".into(),release["id"].as_str().ok_or("release id")?.into()]);} else {args.extend(["--release-list".into(),"yes".into()]);}
                self.preview = None;
                self.start(args)?;
            }
            SOURCELOAD => {
                if let Some(run) = self.history_run.clone() {
                    let chosen=self.chosen();if chosen.len()!=1{return Err("打开保存来源须选择一个精确曲目".into());}
                    let mut args = self.base("history-source-open", run.parent().ok_or("history root")?);
                    args.extend(["--run".into(), run.to_string_lossy().into_owned()]);
                    args.extend(["--track-id".into(),self.objects[chosen[0]]["track_id"].as_str().ok_or("trackID")?.into()]);
                    self.start(args)?;
                    return Ok(());
                }
                if let Some(dir) = folder(
                    self.hwnd,
                    "选择此工作目录下的来源任务（含 source-receipt.json）；仅离线读取",
                ) {
                    let root = self.new_root()?;
                    let mut args = self.base("status", &root);
                    args.extend(["--run".into(), dir.to_string_lossy().into_owned()]);
                    self.preview = None;
                    self.start(args)?;
                }
            }
            SOURCEREVIEW => {
                if let Some(run) = self.history_run.clone() {
                    let chosen = self.chosen();
                    if chosen.len() != 1 {
                        return Err("复核须选择一个精确历史条目".into());
                    }
                    let row = &self.objects[chosen[0]];
                    let track = row["track_id"].as_str().ok_or("history trackID")?;
                    let mut args = self.base("history-review", run.parent().ok_or("history root")?);
                    let decision = match SendMessageW(self.h(SOURCEDECISION), CB_GETCURSEL, 0, 0) {
                        1 => "correct",
                        2 => "wrong",
                        3 => "held",
                        _ => "unknown",
                    };
                    let statement = txt(self.h(REVIEW));
                    huaidj_identity_cover::review::normalize_statement(&statement)?;
                    args.extend([
                        "--run".into(),
                        run.to_string_lossy().into_owned(),
                        "--track-id".into(),
                        track.into(),
                        "--decision".into(),
                        decision.into(),
                        "--review".into(),
                        statement,
                        "--role".into(),
                        if SendMessageW(self.h(ROLE), CB_GETCURSEL, 0, 0) == 1 {
                            "front_reviewed".into()
                        } else {
                            "source_image".into()
                        },
                    ]);
                    if self
                        .history_candidate
                        .as_ref()
                        .is_some_and(|(id, _)| id == track)
                    {
                        args.extend([
                            "--candidate".into(),
                            self.history_candidate.as_ref().unwrap().1.clone(),
                        ]);
                    } else if self.source_result["target"]["track_id"] == track {
                        let source = self.source_run.as_ref().ok_or("source session")?;
                        args.extend([
                            "--source-session".into(),
                            source.to_string_lossy().into_owned(),
                        ]);
                        let n = SendMessageW(self.h(SOURCEIMAGE), CB_GETCURSEL, 0, 0);
                        if n >= 0 {
                            if let Some(image) = self.source_result["images"]
                                .as_array()
                                .and_then(|v| v.get(n as usize))
                            {
                                args.extend([
                                    "--candidate".into(),
                                    image["image_id"].as_str().ok_or("imageID")?.into(),
                                ]);
                            }
                        }
                    } else if decision == "correct" {
                        let n = SendMessageW(self.h(HISTORYCANDIDATE), CB_GETCURSEL, 0, 0);
                        if n < 0 {
                            return Err("请明确选择本地来源候选；不会默认首项".into());
                        }
                        let c = row["history"]["candidates"]
                            .as_array()
                            .and_then(|cs| cs.get(n as usize))
                            .ok_or("local candidate")?;
                        args.extend([
                            "--candidate".into(),
                            c["source_id"].as_str().ok_or("sourceID")?.into(),
                        ]);
                    }
                    self.start(args)?;
                    return Ok(());
                }
                let dir = self.source_run.as_ref().ok_or("请先检索或打开保存来源")?;
                let root = dir.parent().ok_or("source root")?;
                let n = SendMessageW(self.h(SOURCEIMAGE), CB_GETCURSEL, 0, 0);
                let image = self.source_result["images"]
                    .as_array()
                    .and_then(|v| if n>=0 {v.get(n as usize)} else {None});
                let decision = match SendMessageW(self.h(SOURCEDECISION), CB_GETCURSEL, 0, 0) {
                    1 => "correct",
                    2 => "wrong",
                    3 => "held",
                    _ => "unknown",
                };
                if decision=="correct" && image.is_none(){return Err("正确复核须明确选择真实来源图片；无图可保存未知/暂缓/错误".into());}
                let statement = txt(self.h(REVIEW));
                huaidj_identity_cover::review::normalize_statement(&statement)?;
                let role = if SendMessageW(self.h(ROLE), CB_GETCURSEL, 0, 0) == 1 {
                    "front_reviewed"
                } else {
                    "source_image"
                };
                let mut args = self.base("source-review", root);
                args.extend([
                    "--run".into(),
                    dir.to_string_lossy().into_owned(),
                    "--decision".into(),
                    decision.into(),
                    "--review".into(),
                    statement,
                    "--role".into(),
                    role.into(),
                ]);
                if let Some(image)=image {args.extend(["--candidate".into(),image["image_id"].as_str().ok_or("imageID")?.into()]);}
                self.start(args)?;
            }
            APPLY => {
                let (dir, s) = self.preview.clone().ok_or("请先生成预览")?;
                let root = dir.parent().ok_or("preview root")?;
                let mut args = self.base("apply", root);
                args.extend([
                    "--preview".into(),
                    dir.to_string_lossy().into_owned(),
                    "--preview-sha".into(),
                    s,
                ]);
                let receipt =
                    huaidj_audio_prepare::ReadOnlyFile::open(&dir.join("preview-receipt.json"))?
                        .json()?;
                if matches!(receipt["kind"].as_str(), Some("cover" | "cover_queue")) {
                    let review = txt(self.h(REVIEW));
                    if !huaidj_identity_cover::review::identity_valid(&review) {
                        return Err("请查看图片及来源，并填写本次用途复核说明".into());
                    }
                    let role = if SendMessageW(self.h(ROLE), CB_GETCURSEL, 0, 0) == 1 {
                        "front_reviewed"
                    } else {
                        "source_image"
                    };
                    args.extend(["--review".into(), review, "--role".into(), role.into()]);
                }
                self.start(args)?;
            }
            CONFIGUREDCOVER => {
                let action=usize::try_from(SendMessageW(self.h(CONFIGUREDACTION),CB_GETCURSEL,0,0)).map_err(|_|"明确选择配置库操作")?;
                if action==5 {let root=self.new_root()?;let args=self.base("configured-publisher-status",&root);self.start(args)?;return Ok(());}
                let task=self.configured_task.as_ref().map(|(r,p,s)|(r.as_path(),p.as_path(),s.as_str()));
                let preview=self.preview.as_ref().map(|(p,s)|(p.as_path(),s.as_str()));
                let args=desktop::workflows::configured_cover_args(action,preview,task,&self.workflow_view,&self.workflow_range()?,&self.objects,&self.chosen(),!txt(self.h(FILTER)).trim().is_empty())?;
                self.start(args)?;
            }
            PURCHASE => {
                let ip = self.inventory.as_ref().ok_or("先打开只读资料库")?.clone();
                let root = self.new_root()?;
                let mut args = self.base("purchase", &root);
                args.extend(["--inventory".into(), ip.to_string_lossy().into_owned()]);
                for n in self.chosen() {
                    args.extend([
                        "--track-id".into(),
                        self.objects[n]["track_id"]
                            .as_str()
                            .ok_or("track ID")?
                            .into(),
                    ]);
                }
                self.start(args)?;
            }
            ORGPROFILE => {
                let ip=self.inventory.clone().ok_or("先打开只读资料库")?;
                if let Some(profile)=files(self.hwnd,"偏好 JSON\0*.json\0",false).first() {let root=self.new_root()?;let mut args=self.base("suggest",&root);args.extend(["--inventory".into(),ip.to_string_lossy().into_owned(),"--profile".into(),profile.to_string_lossy().into_owned()]);self.start(args)?;}
            }
            ORGREVIEW | ORGEXPORT => {
                let run=self.session.clone().ok_or("先保存整理建议或迁移歌单")?;let root=self.new_root()?;
                let mut args=self.base(if id==ORGREVIEW{"organization-review"}else{"organization-export"},&root);
                args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),self.last["session_sha256"].as_str().ok_or("先回读保存任务版本")?.into()]);
                if id==ORGREVIEW {
                    let chosen=self.chosen();if chosen.len()!=1{return Err("明确选择一个曲目或歌单位置".into());}
                    let action=match SendMessageW(self.h(ORGDECISION),CB_GETCURSEL,0,0){0=>"accept",1=>"reject",2=>"held",3=>"select",4=>"map",5=>"exclude",_=>return Err("明确选择核对决定".into())};
                    args.extend(["--entry".into(),self.objects[chosen[0]]["review_key"].as_str().ok_or("review key")?.into(),"--decision".into(),action.into(),"--review".into(),txt(self.h(REVIEW))]);
                    if matches!(action,"select"|"map") {let c=txt(self.h(ORGCANDIDATE));if c.trim().is_empty(){return Err("从条目候选详情明确输入 object_ref；缺曲映射输入准确目标身份".into());}args.extend(["--candidate".into(),c]);}
                }
                self.start(args)?;
            }
            SUGGEST => {
                let ip = self.inventory.as_ref().ok_or("先打开只读资料库")?.clone();
                let root = self.new_root()?;
                let mut args = self.base("suggest", &root);
                args.extend([
                    "--inventory".into(),
                    ip.to_string_lossy().into_owned(),
                    "--learn-stars".into(),
                    if SendMessageW(self.h(LEARN), BM_GETCHECK, 0, 0) == BST_CHECKED as isize {
                        "yes"
                    } else {
                        "no"
                    }
                    .into(),
                    "--context".into(),
                    txt(self.h(CONTEXT)),
                ]);
                self.start(args)?;
            }
            SCAN => {
                if let Some(q)=self.quality_run.clone() {
                    let root=q.parent().ok_or("quality root")?;let mut args=self.base("quality-scan",root);
                    args.extend(["--run".into(),q.to_string_lossy().into_owned()]);
                    args.extend(self.workflow_execution(false)?);
                    args.extend(desktop::workflows::quality_scan_options_for_view(SendMessageW(self.h(FRESHSCAN),BM_GETCHECK,0,0)==BST_CHECKED as isize,self.health_cache.as_deref(),&self.workflow_view));
                    self.start(args)?;return Ok(());
                }
                if self.inventory.is_some(){return Err("先打开库内质量覆盖，核对授权排除项，再按 ID/UUID 选择测量".into());}
                let root = self.new_root()?;
                let mut args = self.base("scan", &root);
                {
                    let chosen = self.chosen();
                    if !self.objects.is_empty() && self.health_cache.is_some() {
                        if chosen.is_empty() {
                            return Err("历史结果请明确选择需要重新检查的曲目；不会自动全扫".into());
                        }
                        for n in chosen {
                            args.extend([
                                "--source".into(),
                                self.objects[n]["path"].as_str().ok_or("path")?.into(),
                            ]);
                        }
                    } else {
                        self.add_scope(&mut args)?;
                    }
                }
                if SendMessageW(self.h(FRESHSCAN), BM_GETCHECK, 0, 0) != BST_CHECKED as isize {
                    if let Some(p) = &self.health_cache {
                        args.extend(["--cache".into(), p.to_string_lossy().into_owned()]);
                    }
                }
                self.start(args)?;
            }
            SET => {
                if let Some(run)=self.session.clone().filter(|p|p.join("tag-session.json").is_file()) {
                    if self.last["playlist_positions"].is_array(){let root=self.new_root()?;let mut args=self.base("tag-set",&root);args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),self.last["session_sha256"].as_str().ok_or("先回读准备任务")?.into()]);self.preview=None;self.start(args)?;return Ok(());}
                }
                let run = self.run.clone().ok_or("先完成准备并回读")?;
                let root = run.parent().and_then(Path::parent).ok_or("run root")?;
                let mut args = self.base("set", root);
                args.extend(["--run".into(), run.to_string_lossy().into_owned()]);
                self.preview = None;
                self.start(args)?;
            }
            CANCEL => {
                if !self.busy {if let Some(run)=self.session.clone().filter(|p|p.join("quality-session.json").is_file() || p.join("organization-session.json").is_file() || p.join("tag-session.json").is_file() || p.join("preview-receipt.json").is_file()){let mut args=self.base("cancel",run.parent().ok_or("task root")?);args.extend(["--run".into(),run.to_string_lossy().into_owned()]);self.start(args)?;return Ok(());}}
                if let Some(dir) = &self.active {
                    let marker = dir.join("cancel.json");
                    if marker.is_file(){let pin=huaidj_audio_prepare::ReadOnlyFile::open(&marker)?;let v=pin.json()?;pin.check()?;if v["cancel_requested"]!=true{return Err("取消标记已变化".into());}}else{huaidj_batch_workflow::save(&marker,&json!({"cancel_requested":true}))?;}
                    set(
                        self.h(SUMMARY),
                        "取消已请求；等待本次后台任务结束并保存终态。已完成结果保留。",
                    );
                } else {
                    set(
                        self.h(SUMMARY),
                        "正在生成预览/检查输入，等待任务目录建立后可取消。未停止其他进程。",
                    );
                }
            }
            STATUS | RESUME | RESTORE => {
                let dir = self.session.clone().ok_or("先打开已存任务")?;
                let root = if id==RESUME {
                    let receipt=dir.join("preview-receipt.json");
                    let doc=if receipt.is_file(){let pin=huaidj_audio_prepare::ReadOnlyFile::open(&receipt)?;let v=pin.json()?;pin.check()?;v}else{Value::Null};
                    let requested=if matches!(doc["kind"].as_str(),Some("cover"|"cover_queue")){dir.parent().ok_or("封面工作根")?.to_path_buf()}else{self.new_root()?};
                    desktop::workflows::recovery_root(&dir,&doc,&requested)?
                } else if dir.join("source-receipt.json").is_file(){if self.history_run.is_some(){dir.parent().ok_or("history source root")?.to_path_buf()}else{self.new_root()?}
                } else {
                    dir.parent().ok_or("session root")?.to_path_buf()
                };
                let mut args = self.base(
                    if id == STATUS {
                        "status"
                    } else if id == RESTORE {
                        "restore"
                    } else {
                        "resume"
                    },
                    &root,
                );
                args.extend(["--run".into(), dir.to_string_lossy().into_owned()]);
                if dir.join("rekordbox-session.json").is_file(){args.extend(["--session-sha".into(),self.last["rekordbox_session_sha256"].as_str().ok_or("先回读曲库快照")?.into()]);}
                if id==RESUME && (dir.join("history-source-log.json").is_file() || dir.join("source-receipt.json").is_file()) {args.extend(["--route".into(),self.source_route().into()]);}
                self.start(args)?;
            }
            OPEN => {
                if let Some(p) = self.report_dir.as_ref().or(self.session.as_ref()) {
                    ShellExecuteW(
                        self.hwnd,
                        wide("open").as_ptr(),
                        wide(&p.to_string_lossy()).as_ptr(),
                        null(),
                        null(),
                        SW_SHOWNORMAL,
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn clear_library(&mut self) {
        self.auto_library_run=None;
        self.auto_library_sha=None;
        self.configured_task=None;
        self.workflow_view=Value::Null;
        self.inventory = None;
        self.playlists.clear();
        self.preview = None;
        self.health_cache = None;
        self.quality_run = None;
        self.cover_cache = None;
        self.history_run = None;
        self.history_candidate = None;
    }
    unsafe fn file_rows(&mut self) {
        self.objects=self.files.iter().map(|p|json!({"path":p,"title":p.file_name().map(|s|s.to_string_lossy().into_owned()),"state":"文件已选择"})).chain(self.roots.iter().map(|p|json!({"path":p,"title":p,"state":"文件夹待预览"}))).collect();
        self.refresh();
        self.controls_enabled();
    }
    unsafe fn tick(&mut self) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::Progress(dir, s) => {
                    if self.closing {
                        let _ = huaidj_batch_workflow::save(
                            &dir.join("cancel.json"),
                            &json!({"cancel_requested":true}),
                        );
                    }
                    self.active = Some(dir);
                    set(self.h(SUMMARY), &s);
                }
                Event::QualityProgress(dir,result)=>{
                    self.progress_pending=false;
                    if self.busy && self.active.as_ref()==Some(&dir) {
                        match result {
                            Ok(v)=>{if let Some(e)=v["snapshot_read_error"].as_str(){set(self.h(SUMMARY),&format!("检查点暂不可读取：{e}；保留上次显示，稍后再读；完成后用回读状态校验。"));}else{desktop::workflows::merge_progress(&mut self.objects,&v);set(self.h(SUMMARY),v["summary_text"].as_str().unwrap_or("进度只作观察，完成后请回读状态"));self.detail();}},
                            Err(e)=>set(self.h(SUMMARY),&format!("进度暂不可读：{e}；任务和已保存结果保留"))
                        }
                    }
                }
                Event::Failure(e) => {
                    self.busy = false;
                    SendMessageW(self.h(BAR), PBM_SETMARQUEE, 0, 0);
                    self.controls_enabled();
                    set(self.h(SUMMARY), &e);
                }
                Event::Done(c, v) => {
                    self.busy = false;
                    if v["configured_operation_response"]==true {
                        if let (Some(root),Some(task),Some(sha))=(v["configured_owned_root"].as_str(),v["configured_task"].as_str(),v["configured_task_sha256"].as_str()) {self.configured_task=Some((PathBuf::from(root),PathBuf::from(task),sha.into()));}
                        if let Some(report)=v["session"].as_str(){self.report_dir=Some(PathBuf::from(report));}
                        SendMessageW(self.h(BAR),PBM_SETMARQUEE,0,0);
                        set(self.h(SUMMARY),&format!("{}\r\n退出码：{c}",v["summary_text"].as_str().unwrap_or("配置库操作结束；保存业务范围保持")));
                        self.controls_enabled();
                        continue;
                    }
                    if v["worklist_scope"].is_object(){self.workflow_view=v.clone();}
                    if let Some(run) = v["history_session"].as_str() {
                        self.history_run = Some(PathBuf::from(run));
                        self.quality_run=None;
                    }
                    if v["history_ledger"].is_string() && !v["preview"].is_string() {
                        self.preview = None;
                    }
                    SendMessageW(self.h(BAR), PBM_SETMARQUEE, 0, 0);
                    if let Some(s) = v["summary_text"].as_str() {
                        set(
                            self.h(SUMMARY),
                            &format!(
                                "{s}\r\n退出码：{c}；报告目录：{}",
                                v["session"].as_str().unwrap_or("任务目录中")
                            ),
                        );
                    }
                    if v["public_source"].is_object() {
                        self.source_run = desktop::selected_session(&v, self.source_run.as_deref());
                        self.source_raw = v["public_source"].clone();
                        self.source_result = desktop::source_presentation(&v).clone();
                        SendMessageW(self.h(SOURCERECORDING), CB_RESETCONTENT, 0, 0);
                        if let Some(records) = self.source_result["recordings"].as_array() {
                            for r in records {
                                SendMessageW(
                                    self.h(SOURCERECORDING),
                                    CB_ADDSTRING,
                                    0,
                                    wide(&format!(
                                        "{} | {} | {} | {}",
                                        r["title"].as_str().unwrap_or(""),
                                        r["artist"].as_str().unwrap_or(""),
                                        r["assessment"]["state"].as_str().unwrap_or("unknown"),
                                        r["recording_id"].as_str().unwrap_or("未选择")
                                    ))
                                    .as_ptr() as isize,
                                );
                            }
                        }
                        SendMessageW(
                            self.h(SOURCERECORDING),
                            CB_SETCURSEL,
                            desktop::source_selection_indices(&self.source_result).0 as usize,
                            0,
                        );
                        self.source_releases();
                        SendMessageW(self.h(SOURCEIMAGE), CB_RESETCONTENT, 0, 0);
                        if let Some(images) = self.source_result["images"].as_array() {
                            for im in images {
                                SendMessageW(
                                    self.h(SOURCEIMAGE),
                                    CB_ADDSTRING,
                                    0,
                                    wide(&format!(
                                        "来源图 {} · {}×{} · 用途待复核",
                                        im["image_id"].as_str().unwrap_or(""),
                                        im["width"],
                                        im["height"]
                                    ))
                                    .as_ptr() as isize,
                                );
                            }
                        }
                        SendMessageW(self.h(SOURCEIMAGE), CB_SETCURSEL, 0, 0);
                        self.source_detail();
                    }
                    if let Some(s) = v["session"].as_str() {
                        self.report_dir = Some(PathBuf::from(s));
                    }
                    self.session = v["history_session"].as_str().map(PathBuf::from).or_else(||desktop::selected_session(&v, self.session.as_deref()));
                    if (v["public_source"].is_object() || v["review"].is_object())
                        && !v["preview"].is_string()
                    {
                        self.preview = None;
                        self.run = None;
                    }
                    if v["public_source"].is_object() {
                        set(
                            self.h(SUMMARY),
                            &desktop::source_summary(&self.source_result),
                        );
                    }
                    if let (Some(root),Some(task),Some(sha))=(v["configured_owned_root"].as_str(),v["configured_task"].as_str(),v["configured_task_sha256"].as_str()) {
                        self.configured_task=Some((PathBuf::from(root),PathBuf::from(task),sha.into()));
                    }
                    if let Some(s) = v["run"].as_str().filter(|_|!v["configured_owned_root"].is_string()) {
                        self.run = Some(PathBuf::from(s));
                    }
                    if let (Some(p), Some(s)) =
                        (v["preview"].as_str(), v["preview_sha256"].as_str())
                    {
                        self.preview = Some((PathBuf::from(p), s.into()));
                    }
                    if let Some(p) = v["inventory"].as_str() {
                        self.inventory = Some(PathBuf::from(p));
                    }
                    if let Some(p)=v["rekordbox_session"].as_str(){self.auto_library_run=Some(PathBuf::from(p));self.auto_library_sha=v["rekordbox_session_sha256"].as_str().map(str::to_owned);self.session=Some(PathBuf::from(p));}
                    if let Some(p)=v["scan_session"].as_str() {self.session=Some(PathBuf::from(p));}
                    if let Some(p)=v["quality_session"].as_str() {self.quality_run=Some(PathBuf::from(p));self.session=Some(PathBuf::from(p));self.history_run=None;}
                    if let Some(p) = v["health_result"].as_str() {
                        if Path::new(p).is_file() {
                            self.health_cache = Some(PathBuf::from(p));
                        }
                    }
                    if let Some(o) = v["objects"].as_array().filter(|_|v["worklist_scope"].is_object() || (self.history_run.is_none() && self.quality_run.is_none())) {
                        if !v["preview"].is_string() {
                            self.preview = None;
                            self.run = v["run"].as_str().map(PathBuf::from);
                        }
                        self.objects = desktop::workflows::rows(&v).unwrap_or_else(||o.clone());
                        if v["status"] == "preview"
                            && self.inventory.is_none()
                            && v["core_preview"].is_object()
                        {
                            self.files = o
                                .iter()
                                .filter_map(|r| r["path"].as_str().map(PathBuf::from))
                                .collect();
                            self.roots.clear();
                        }
                        self.refresh();
                    } else if let Some(positions)=desktop::playlist_rows(&v){self.objects=positions;self.refresh();
                    } else if let Some(items) = v["result"]["items"].as_array() {
                        for object in &mut self.objects {
                            if let Some(item) = items.iter().find(|item| {
                                item["source"]["path"]
                                    .as_str()
                                    .zip(object["path"].as_str())
                                    .is_some_and(|(a, b)| {
                                        a.replace('/', "\\")
                                            .eq_ignore_ascii_case(&b.replace('/', "\\"))
                                    })
                            }) {
                                object["state"] = item["state"].clone();
                                object["prepared_output"] = item["ready"].clone();
                                object["prepare_error"] = item["error"].clone();
                                object["source_quality"] = item["source_quality"].clone();
                                object["output_quality"] = item["output_quality"].clone();
                            }
                        }
                        self.refresh();
                    } else if let Some(updates) = v["result"]["updates"].as_array() {
                        for object in &mut self.objects {
                            if let Some(update) = updates.iter().find(|update| {
                                update["id"] == object["track_id"]
                                    && update["uuid"] == object["uuid"]
                            }) {
                                object["state"] = json!("completed_in_new_isolated_library");
                                object["new_cover_path"] = update["new_ImagePath"].clone();
                            }
                        }
                        self.refresh();
                    }
                    if let Some(p) = v["playlists"].as_array() {
                        self.playlists = p.clone();
                        if v["worklist_scope"].is_object(){self.playlists.insert(0,json!({"id":"__whole_library__","name":"全库（排除项保留）","entries":desktop::workflows::whole_count(&v)}));}
                        SendMessageW(self.h(PLAYLIST), CB_RESETCONTENT, 0, 0);
                        for r in &self.playlists {
                            SendMessageW(
                                self.h(PLAYLIST),
                                CB_ADDSTRING,
                                0,
                                wide(&desktop::playlist_label(r))
                                .as_ptr() as isize,
                            );
                        }
                        SendMessageW(self.h(PLAYLIST), CB_SETCURSEL, 0, 0);
                        if let Some(id)=v["worklist_scope"]["playlist_id"].as_str(){
                            if let Some(n)=self.playlists.iter().position(|p|p["id"]==id){SendMessageW(self.h(PLAYLIST),CB_SETCURSEL,n,0);SendMessageW(self.h(USEPLAYLIST),BM_SETCHECK,BST_CHECKED as usize,0);}
                        }
                    }
                    self.last = v;
                    if self.last["worklist_scope"].is_object(){self.refresh();self.flow();}
                    if self.last["tag_session"].is_string() {
                        if let Some(n)=desktop::saved_preset_index(&self.last){SendMessageW(self.h(PRESET),CB_SETCURSEL,n,0);}
                        if let Some(keys)=self.last["selected_keys"].as_array(){
                            for (visible,object) in self.visible.iter().enumerate(){
                                let selected=keys.contains(&self.objects[*object]["key"]);
                                SendMessageW(self.h(LIST),LB_SETSEL,selected as usize,visible as isize);
                            }
                        }
                    }
                    self.controls_enabled();
                }
            }
        }
        if self.busy {
            set(
                self.h(CANCEL),
                &format!("取消 {}s", self.start.elapsed().as_secs()),
            );
            if self.progress_tick.elapsed().as_secs() >= 1 {
                self.progress();
            }
        }
        if self.closing && !self.busy {
            PostMessageW(self.hwnd, WM_APP + 1, 0, 0);
        }
    }
    unsafe fn progress(&mut self) {
        let Some(dir) = self.active.clone() else {
            return;
        };
        if dir.join("quality-session.json").is_file() {
            if self.progress_pending || self.progress_tick.elapsed().as_secs()<4 {return;}
            self.progress_pending=true;self.progress_tick=Instant::now();
            let tx=self.tx.clone();std::thread::spawn(move||{let result=huaidj_prepare_cli::guided::quality_progress_metadata(&dir);let _=tx.send(Event::QualityProgress(dir,result));});return;
        }
        self.progress_tick=Instant::now();
        let events = dir.join("prepared/events");
        let scan = dir.join("scanned");
        let folder = if events.is_dir() { events } else { scan };
        let Ok(entries) = fs::read_dir(folder) else {
            return;
        };
        let latest = entries
            .filter_map(std::result::Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                    s.ends_with(".json")
                        && (s.starts_with("checkpoint-")
                            || s.chars().next().is_some_and(|c| c.is_ascii_digit()))
                })
            })
            .max_by_key(|p| p.metadata().ok().and_then(|m| m.modified().ok()));
        if let Some(p) = latest {
            if let Ok(raw) = fs::read(p) {
                if raw.len() < 32 * 1024 * 1024 {
                    if let Ok(v) = serde_json::from_slice::<Value>(&raw) {
                        let n = v["items"].as_array().map(Vec::len).unwrap_or(0);
                        set(self.h(SUMMARY),&format!("本次任务运行 {} 秒；最新检查点 {} 项。成功 {}，失败 {}，尚未开始 {}。取消会保存终态。",self.start.elapsed().as_secs(),n,v["summary"]["success"],v["summary"]["failed"],v["summary"]["not_started"]));
                    }
                }
            }
        }
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_APP + 1 {
        DestroyWindow(hwnd);
        return 0;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if msg == WM_NCCREATE {
        let c = &*(l as *const CREATESTRUCTW);
        let a = c.lpCreateParams as *mut App;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, a as isize);
        (*a).hwnd = hwnd;
    }
    let ptr = if ptr.is_null() {
        GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App
    } else {
        ptr
    };
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    if !matches!(
        msg,
        WM_CREATE
            | WM_SIZE
            | WM_DPICHANGED
            | WM_COMMAND
            | WM_TIMER
            | WM_CLOSE
            | WM_DESTROY
            | WM_GETMINMAXINFO
    ) || (*ptr).in_handler
    {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    (*ptr).in_handler = true;
    let a = &mut *ptr;
    let result = match msg {
        WM_CREATE => {
            if let Err(e) = a.init() {
                show_error(&e);
                -1
            } else {
                0
            }
        }
        WM_SIZE => {
            a.layout();
            0
        }
        WM_GETMINMAXINFO => {
            let m = &mut *(l as *mut MINMAXINFO);
            m.ptMinTrackSize.x = (850 * a.dpi as i32 / 96).min(GetSystemMetrics(SM_CXSCREEN) - 40);
            m.ptMinTrackSize.y = (740 * a.dpi as i32 / 96).min(GetSystemMetrics(SM_CYSCREEN) - 60);
            0
        }
        WM_DPICHANGED => {
            a.dpi = (w & 0xffff) as u32;
            a.make_font();
            let r = &*(l as *const RECT);
            SetWindowPos(
                hwnd,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            a.layout();
            0
        }
        WM_COMMAND => {
            let id = (w & 0xffff) as i32;
            let code = (w >> 16) as u32;
            if id == FLOW && code == CBN_SELCHANGE as u32 {
                a.flow();
            } else if id == FILTER && code == EN_CHANGE {
                if a.workflow_view.is_object(){a.preview=None;a.controls_enabled();}
                a.refresh();
            } else if (id==PLAYLIST && code==CBN_SELCHANGE) || (id==USEPLAYLIST && code==BN_CLICKED as u32) {
                if let Err(e)=a.change_workflow_scope(){set(a.h(SUMMARY),&e);}
            } else if id == LIST && code == LBN_SELCHANGE as u32 {
                if a.workflow_view.is_object(){a.preview=None;a.controls_enabled();}
                a.detail();
            } else if id == HISTORYCANDIDATE && code == CBN_SELCHANGE {
                if let Err(e) = a.command(HISTORYCANDIDATE) {
                    show_error(&e);
                }
            } else if (matches!(id, TITLE | ARTIST | ALBUM | GENRE | COMMENT | VERSION | ART | DEST)
                && code == EN_CHANGE)
                || (id == PRESET && code == CBN_SELCHANGE as u32)
            {
                a.preview = None;
                a.controls_enabled();
            } else if id == SOURCERECORDING && code == CBN_SELCHANGE {
                a.source_releases();
                a.source_detail();
            } else if (id == SOURCEIMAGE || id == SOURCERELEASE) && code == CBN_SELCHANGE {
                a.source_detail();
            } else if code == BN_CLICKED {
                if let Err(e) = a.command(id) {
                    show_error(&e);
                }
            }
            0
        }
        WM_TIMER => {
            a.tick();
            0
        }
        WM_CLOSE => {
            if a.busy {
                a.closing = true;
                if let Some(dir) = &a.active {
                    let _ = huaidj_batch_workflow::save(
                        &dir.join("cancel.json"),
                        &json!({"cancel_requested":true}),
                    );
                }
                set(
                    a.h(SUMMARY),
                    "正在取消并等待本次后台保存。完成后关闭工作台。",
                );
            } else {
                PostMessageW(hwnd, WM_APP + 1, 0, 0);
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            if !a.bitmap.is_null() {
                DeleteObject(a.bitmap);
            }
            if !a.font.is_null() {
                DeleteObject(a.font);
            }
            if a.gdi != 0 {
                GdiplusShutdown(a.gdi);
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    };
    (*ptr).in_handler = false;
    result
}
pub fn run() -> Result<(), String> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let ic = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS,
        };
        InitCommonControlsEx(&ic);
        let class = wide("MixtapeSharedRustWorkbench059");
        let instance = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
            ..zeroed()
        };
        if RegisterClassW(&wc) == 0 {
            return Err("注册工作台窗口失败".into());
        }
        let mut app = Box::new(App::new());
        let dpi = GetDpiForSystem().max(96) as i32;
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide(&desktop::caption()).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            (1080 * dpi / 96).min(GetSystemMetrics(SM_CXSCREEN) - 40),
            (780 * dpi / 96).min(GetSystemMetrics(SM_CYSCREEN) - 60),
            null_mut(),
            null_mut(),
            instance,
            (&mut *app as *mut App).cast(),
        );
        if hwnd.is_null() {
            return Err("创建工作台窗口失败".into());
        }
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        CoUninitialize();
        Ok(())
    }
}
