//! Owned-sample writer; no database, account, download or source delete API.
//! https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew
//! https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setfileinformationbyhandle
//! https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_rename_info
use crate::{parse, Kind, Result, MAX_BYTES};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, PathBuf},
};
#[cfg(not(target_pointer_width = "64"))]
compile_error!("The FILE_RENAME_INFO implementation requires a 64-bit Windows target");
const REPARSE: u32 = 0x00200000;
const BACKUP: u32 = 0x02000000;
const MARKER: &[u8] = b"huaidj-owned-sample-sandbox-v1\n";
const MAX_ACTIONS: usize = 512;
const MAX_FILE: u64 = 2 * 1024 * 1024 * 1024;
#[repr(C)]
struct WinInfo {
    f: [u32; 13],
}
#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const u8,
        creation: u32,
        flags: u32,
        template: *mut u8,
    ) -> *mut u8;
    fn GetFileInformationByHandle(handle: *mut u8, info: *mut WinInfo) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
}
#[repr(C)]
struct IoStatus {
    status: usize,
    information: usize,
}
#[link(name = "ntdll")]
extern "system" {
    fn NtSetInformationFile(
        handle: *mut u8,
        io: *mut IoStatus,
        info: *const u8,
        size: u32,
        class: u32,
    ) -> i32;
    fn RtlNtStatusToDosError(status: i32) -> u32;
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}
fn sha(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub volume: u32,
    pub index: u64,
}
fn info(f: &File) -> Result<WinInfo> {
    let mut i = WinInfo { f: [0; 13] };
    if unsafe { GetFileInformationByHandle(f.as_raw_handle().cast(), &mut i) } == 0 {
        return Err(err(std::io::Error::last_os_error()));
    }
    if i.f[0] & 0x400 != 0 {
        return Err("reparse 对象被拒绝".into());
    }
    Ok(i)
}
fn id(f: &File) -> Result<Identity> {
    let i = info(f)?;
    Ok(Identity {
        volume: i.f[7],
        index: ((i.f[11] as u64) << 32) | i.f[12] as u64,
    })
}
fn regular(f: &File) -> Result<()> {
    let i = info(f)?;
    if i.f[0] & 0x10 != 0 || i.f[10] != 1 {
        return Err("只接受单链接普通文件，目录/硬链接被拒绝".into());
    }
    Ok(())
}
fn read_open(p: &Path) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(REPARSE)
        .open(p)
        .map_err(err)?;
    regular(&f)?;
    Ok(f)
}
fn create(p: &Path, rename: bool) -> Result<File> {
    let mut o = OpenOptions::new();
    o.read(true)
        .write(true)
        .create_new(true)
        .share_mode(1)
        .custom_flags(REPARSE);
    if rename {
        o.access_mode(0x80000000 | 0x40000000 | 0x00010000);
    }
    let f = o.open(p).map_err(err)?;
    regular(&f)?;
    Ok(f)
}
fn bytes(p: &Path) -> Result<Vec<u8>> {
    let f = read_open(p)?;
    if f.metadata().map_err(err)?.len() > MAX_BYTES as u64 {
        return Err("控制文件超过16MiB".into());
    }
    let mut b = Vec::new();
    f.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut b)
        .map_err(err)?;
    if b.len() > MAX_BYTES {
        return Err("控制文件超过16MiB".into());
    }
    Ok(b)
}
fn write_new(p: &Path, b: &[u8]) -> Result<()> {
    let mut f = create(p, false)?;
    f.write_all(b).map_err(err)?;
    f.sync_all().map_err(err)
}
fn write_json(p: &Path, v: &impl Serialize) -> Result<()> {
    write_new(p, &serde_json::to_vec_pretty(v).map_err(err)?)
}
fn digest(f: &mut File) -> Result<(u64, String)> {
    f.seek(SeekFrom::Start(0)).map_err(err)?;
    let mut h = Sha256::new();
    let mut buffer = [0u8; 65536];
    let mut count = 0;
    loop {
        let n = f.read(&mut buffer).map_err(err)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > MAX_FILE {
            return Err("样本超过2GiB".into());
        }
        h.update(&buffer[..n]);
    }
    f.seek(SeekFrom::Start(0)).map_err(err)?;
    Ok((count, format!("{:x}", h.finalize())))
}
fn component(s: &str) -> Result<()> {
    if s.is_empty()
        || s == "."
        || s == ".."
        || s.ends_with(['.', ' '])
        || s.chars().any(|c| c < ' ' || "<>:\"/\\|?*".contains(c))
    {
        return Err(format!("非法路径分量：{s:?}"));
    }
    let base = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        base.strip_prefix(p).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        return Err("设备名称被拒绝".into());
    }
    Ok(())
}
fn absolute(p: &Path) -> Result<PathBuf> {
    let p = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map_err(err)?.join(p)
    };
    let s = p.to_str().ok_or("路径必须是Unicode")?;
    let b = s.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return Err("只接受本地盘绝对路径，不接受UNC/设备命名空间".into());
    }
    if s.encode_utf16().count() > 240 {
        return Err("路径上限240个UTF-16单元".into());
    }
    if unsafe { GetDriveTypeW(wide(Path::new(&s[..3])).as_ptr()) } != 3 {
        return Err("只接受固定本地磁盘，USB/网络盘被拒绝".into());
    }
    for c in p.components() {
        match c {
            Component::Normal(n) => component(n.to_str().ok_or("非法Unicode")?)?,
            Component::ParentDir | Component::CurDir => return Err("路径遍历被拒绝".into()),
            _ => {}
        }
    }
    for n in s[3..].split(['\\', '/']) {
        component(n)?;
    }
    Ok(p)
}
fn relative(p: &Path, base: &Path) -> Result<PathBuf> {
    let r = p
        .strip_prefix(base)
        .map_err(|_| "源/目标必须位于指定样本沙箱子目录")?;
    if r.as_os_str().is_empty() {
        return Err("不能把目录本身当文件".into());
    }
    Ok(r.to_path_buf())
}
// Keep ancestor directory handles without write/delete sharing; reject reparse chains.
pub fn canonical_plan_path(s: &str) -> Result<PathBuf> {
    absolute(Path::new(
        &s.trim_start_matches('\u{feff}').replace('/', "\\"),
    ))
}
fn plan_path(s: &str) -> Result<PathBuf> {
    canonical_plan_path(s)
}
fn pin_dirs(p: &Path, make: bool) -> Result<Vec<File>> {
    let mut pins = Vec::new();
    let mut current = PathBuf::new();
    for c in p.components() {
        current.push(c.as_os_str());
        if matches!(c, Component::Prefix(_)) {
            continue;
        }
        if make && matches!(c, Component::Normal(_)) {
            match fs::create_dir(&current) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(err(e)),
            }
        }
        let w = wide(&current);
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                0,
                1,
                std::ptr::null(),
                3,
                REPARSE | BACKUP,
                std::ptr::null_mut(),
            )
        };
        if h as isize == -1 {
            return Err(format!(
                "pin directory {}: {}",
                current.display(),
                std::io::Error::last_os_error()
            ));
        }
        let f = unsafe { File::from_raw_handle(h.cast()) };
        if info(&f)?.f[0] & 0x10 == 0 {
            return Err("祖先不是普通目录".into());
        }
        pins.push(f);
    }
    Ok(pins)
}
struct Sandbox {
    root: PathBuf,
    _pins: Vec<File>,
    _marker: File,
    _lock: File,
}
impl Sandbox {
    fn open(p: &Path) -> Result<Self> {
        let root = absolute(p)?;
        let mut pins = pin_dirs(&root, false)?;
        let mut marker = read_open(&root.join("SAMPLE_SANDBOX.txt"))?;
        let mut b = Vec::new();
        Read::by_ref(&mut marker)
            .take(128)
            .read_to_end(&mut b)
            .map_err(err)?;
        if b != MARKER {
            return Err("没有本工具新建的样本沙箱标记".into());
        }
        for d in [
            "input",
            "output",
            "control",
            "control\\staging",
            "control\\events",
        ] {
            pins.extend(pin_dirs(&root.join(d), false)?);
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .custom_flags(REPARSE)
            .open(root.join("control\\lock"))
            .map_err(|e| format!("沙箱忙/锁失败：{e}"))?;
        regular(&lock)?;
        Ok(Self {
            root,
            _pins: pins,
            _marker: marker,
            _lock: lock,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub set: String,
    pub input_index: u64,
    pub source: String,
    pub target: String,
    pub identity: Identity,
    pub size: u64,
    pub sha256: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub schema: String,
    pub sandbox: String,
    pub original_plan_sha256: String,
    pub original_generated_at: String,
    pub actions: Vec<Action>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    schema: String,
    review_sha256: String,
    action: usize,
    identity: Identity,
    size: u64,
    sha256: String,
}
fn validate_target_layout<'a>(targets: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let targets: Vec<&str> = targets.into_iter().collect();
    let mut keys = std::collections::BTreeSet::new();
    for target in &targets {
        if !keys.insert(crate::normalized(target)) {
            return Err("duplicate target".into());
        }
    }
    for target in targets {
        for ancestor in Path::new(target).ancestors().skip(1) {
            if keys.contains(&crate::normalized(
                ancestor.to_str().ok_or("invalid Unicode target")?,
            )) {
                return Err("target file is also another target's directory".into());
            }
        }
    }
    Ok(())
}
fn receipt_matches(b: &[u8], h: &str, i: usize, a: &Action, identity: &Identity) -> Result<bool> {
    // A torn older attempt is not ownership proof. Keep looking for a valid
    // receipt bound to the actual target's FileID/hash/review; never adopt bytes alone.
    Ok(serde_json::from_slice::<Event>(b)
        .is_ok_and(|event| event_matches(&event, h, i, a, identity)))
}
fn load_review(s: &Sandbox, expected: &str) -> Result<(Review, String)> {
    if expected.len() != 64 || !expected.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("需要完整64位review SHA256".into());
    }
    let b = bytes(&s.root.join("control\\review.json"))?;
    let h = sha(&b);
    if h != expected {
        return Err("复核计划SHA不匹配".into());
    }
    let r: Review = serde_json::from_slice(&b).map_err(err)?;
    if r.schema != "mixtape.sample-copy-review/1"
        || Path::new(&r.sandbox) != s.root
        || r.actions.is_empty()
        || r.actions.len() > MAX_ACTIONS
    {
        return Err("复核计划范围/版本无效".into());
    }
    let mut targets = std::collections::BTreeSet::new();
    for a in &r.actions {
        let sp = absolute(Path::new(&a.source))?;
        relative(&sp, &s.root.join("input"))?;
        let tp = absolute(Path::new(&a.target))?;
        relative(&tp, &s.root.join("output"))?;
        if !targets.insert(crate::normalized(&a.target)) {
            return Err("复核计划重复目标".into());
        }
    }
    validate_target_layout(r.actions.iter().map(|a| a.target.as_str()))?;
    Ok((r, h))
}
pub fn init(p: &Path, demo: bool) -> Result<Value> {
    let root = absolute(p)?;
    let _parents = pin_dirs(root.parent().ok_or("需要父目录")?, false)?;
    fs::create_dir(&root).map_err(|e| format!("必须使用不存在的新目录：{e}"))?;
    let _root = pin_dirs(&root, false)?;
    for d in [
        "input",
        "output",
        "control",
        "control\\staging",
        "control\\events",
    ] {
        fs::create_dir(root.join(d)).map_err(err)?;
    }
    write_new(&root.join("control\\lock"), b"")?;
    write_new(&root.join("SAMPLE_SANDBOX.txt"), MARKER)?;
    if demo {
        let wav = tone();
        write_new(&root.join("input\\合成 样本.wav"), &wav)?;
        let mut wav2 = wav.clone();
        wav2[44] = 1;
        write_new(&root.join("input\\Second.wav"), &wav2)?;
        let actions = vec![
            json!({"playlist_name":"示例 SET A","input_index":1,"status":"playlist_found","source":root.join("input\\合成 样本.wav"),"target":root.join("output\\示例 SET A\\01 - Synth - 中文曲目.wav")}),
            json!({"playlist_name":"示例 SET A","input_index":2,"status":"playlist_found","source":root.join("input\\Second.wav"),"target":root.join("output\\示例 SET A\\02 - Synth - Second.wav")}),
            json!({"playlist_name":"示例 SET B","input_index":1,"status":"playlist_duplicate","source":root.join("input\\合成 样本.wav"),"target":root.join("output\\示例 SET B\\01 - Synth - 中文曲目.wav")}),
        ];
        write_json(
            &root.join("file-organize-plan.json"),
            &json!({"mode":"dry-run","generated_at":"2026-10-06T00:00:00Z","actions":actions}),
        )?;
    }
    Ok(
        json!({"status":"sandbox_created","sandbox":root,"demo":demo,"plan":root.join("file-organize-plan.json")}),
    )
}
fn tone() -> Vec<u8> {
    let data = 4410u32 * 2;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + data).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(44100u32.to_le_bytes());
    b.extend(88200u32.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(data.to_le_bytes());
    for i in 0..4410 {
        let v = ((i as f64 * 440.0 * std::f64::consts::TAU / 44100.0).sin() * 4000.0) as i16;
        b.extend(v.to_le_bytes());
    }
    b
}
pub fn prepare(p: &Path, plan: &Path) -> Result<Value> {
    let s = Sandbox::open(p)?;
    let plan = absolute(plan)?;
    relative(&plan, &s.root)?;
    let _plan_parents = pin_dirs(plan.parent().ok_or("计划无父目录")?, false)?;
    let b = bytes(&plan)?;
    let preview = parse(
        &b,
        plan.to_string_lossy().into(),
        NaiveDate::from_ymd_opt(2026, 10, 6).unwrap(),
    )?;
    if preview.kind != Kind::Files || preview.recorded_mode != "dry-run" {
        return Err("只接受保存的dry-run file-organize-plan".into());
    }
    if preview.rows.is_empty() || preview.rows.len() > MAX_ACTIONS {
        return Err("本切片接受1..512个明确动作".into());
    }
    if !preview.duplicate_target_groups.is_empty() {
        return Err("重复目标路径候选，必须人工解决后重新prepare".into());
    }
    let mut actions = Vec::new();
    let mut pins = Vec::new();
    let mut sources = Vec::new();
    let mut total = 0u64;
    for row in preview.rows {
        let source = plan_path(&row.source)?;
        let target = plan_path(&row.target)?;
        relative(&source, &s.root.join("input"))?;
        relative(&target, &s.root.join("output"))?;
        pins.extend(pin_dirs(source.parent().ok_or("源无父目录")?, false)?);
        let mut f = read_open(&source)?;
        let identity = id(&f)?;
        let (size, sha256) = digest(&mut f)?;
        total += size;
        if total > 16 * 1024 * 1024 * 1024 {
            return Err("批次总样本上限16GiB".into());
        }
        reject_existing(&target)?;
        actions.push(Action {
            set: row.set,
            input_index: row.input_index,
            source: source.to_string_lossy().into(),
            target: target.to_string_lossy().into(),
            identity,
            size,
            sha256,
        });
        sources.push(f);
    }
    validate_target_layout(actions.iter().map(|a| a.target.as_str()))?;
    let r = Review {
        schema: "mixtape.sample-copy-review/1".into(),
        sandbox: s.root.to_string_lossy().into(),
        original_plan_sha256: sha(&b),
        original_generated_at: preview.generated_at,
        actions,
    };
    let rb = serde_json::to_vec_pretty(&r).map_err(err)?;
    write_new(&s.root.join("control\\review.json"), &rb)?;
    Ok(
        json!({"status":"prepared","review_sha256":sha(&rb),"review":s.root.join("control\\review.json"),"actions":r.actions,"audio_copies":0,"source_plan_association":"this_single_file_plan_sha_bound"}),
    )
}
fn reject_existing(p: &Path) -> Result<()> {
    match fs::symlink_metadata(p) {
        Ok(_) => Err(format!("外来已有目标被拒绝：{}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(err(e)),
    }
}
// x64 FILE_RENAME_INFO: BOOLEAN@0, HANDLE@8, DWORD@16, WCHAR@20.
// By-handle publication of our staging copy, ReplaceIfExists=FALSE.
fn rename_record(parent: usize, name: &std::ffi::OsStr) -> (Vec<u64>, u32) {
    let w: Vec<u16> = name.encode_wide().collect();
    let size = 20 + w.len() * 2;
    let mut aligned = vec![0u64; size.div_ceil(8)];
    let b = unsafe {
        std::slice::from_raw_parts_mut(aligned.as_mut_ptr().cast::<u8>(), aligned.len() * 8)
    };
    b[8..16].copy_from_slice(&parent.to_le_bytes());
    b[16..20].copy_from_slice(&((w.len() * 2) as u32).to_le_bytes());
    for (i, c) in w.iter().enumerate() {
        b[20 + i * 2..22 + i * 2].copy_from_slice(&c.to_le_bytes());
    }
    (aligned, size as u32)
}
fn publish(f: &File, parent: &File, target: &Path) -> Result<()> {
    let name = target.file_name().ok_or("target has no file name")?;
    let (record, size) = rename_record(parent.as_raw_handle() as usize, name);
    let b = record.as_ptr().cast::<u8>();
    let mut io = IoStatus {
        status: 0,
        information: 0,
    };
    let status = unsafe { NtSetInformationFile(f.as_raw_handle().cast(), &mut io, b, size, 10) };
    if status < 0 {
        return Err(format!(
            "无覆盖句柄相对发布失败：NTSTATUS {status:#010x}, {}",
            std::io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)
        ));
    }
    Ok(())
}
fn event_path(s: &Sandbox, prefix: &str, i: usize, attempt: usize) -> PathBuf {
    s.root
        .join("control\\events")
        .join(format!("{prefix}-{i:04}-{attempt:04}.json"))
}
fn event_matches(e: &Event, h: &str, i: usize, a: &Action, identity: &Identity) -> bool {
    e.schema == "mixtape.sample-copy-stage/1"
        && e.review_sha256 == h
        && e.action == i
        && e.identity == *identity
        && e.size == a.size
        && e.sha256 == a.sha256
}
fn existing_owned(s: &Sandbox, h: &str, i: usize, a: &Action) -> Result<Option<File>> {
    let target = Path::new(&a.target);
    match fs::symlink_metadata(target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(e)),
        Ok(_) => {}
    }
    let mut f = read_open(target)?;
    let identity = id(&f)?;
    let (size, hash) = digest(&mut f)?;
    if size != a.size || hash != a.sha256 {
        return Err("已有目标字节被修改，恢复拒绝".into());
    }
    for entry in fs::read_dir(s.root.join("control\\events")).map_err(err)? {
        let entry = entry.map_err(err)?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(&format!("staged-{i:04}-"))
            && receipt_matches(&bytes(&entry.path())?, h, i, a, &identity)?
        {
            return Ok(Some(f));
        }
    }
    Err("已有目标不属于此复核计划（仅同哈希不够），拒绝覆盖/接管".into())
}
#[derive(Debug, Clone, Copy)]
pub enum Stop {
    None,
    AfterStage(usize),
    AfterPublish(usize),
    DuringCopy(usize),
}
struct Preflight {
    sources: Vec<File>,
    owned: Vec<Option<File>>,
    target_dirs: Vec<File>,
    _pins: Vec<File>,
}
fn preflight(s: &Sandbox, r: &Review, h: &str, make: bool) -> Result<Preflight> {
    let mut sources = Vec::new();
    let mut owned = Vec::new();
    let mut target_dirs = Vec::new();
    let mut pins = Vec::new();
    for (i, a) in r.actions.iter().enumerate() {
        let sp = Path::new(&a.source);
        let tp = Path::new(&a.target);
        pins.extend(pin_dirs(sp.parent().ok_or("源无父目录")?, false)?);
        let mut parent = tp.parent().ok_or("目标无父目录")?;
        while !parent.exists() {
            parent = parent.parent().ok_or("目标父目录不存在")?;
        }
        pins.extend(pin_dirs(parent, false)?);
        let mut f = read_open(sp)?;
        let (size, hash) = digest(&mut f)?;
        if id(&f)? != a.identity || size != a.size || hash != a.sha256 {
            return Err(format!("第{}项源身份/字节与复核计划不同", i + 1));
        }
        owned.push(existing_owned(s, h, i, a)?);
        sources.push(f);
    }
    if make {
        for a in &r.actions {
            let mut dirs = pin_dirs(Path::new(&a.target).parent().ok_or("无目标目录")?, true)?;
            target_dirs.push(dirs.pop().ok_or("target parent pin missing")?);
            pins.extend(dirs);
        }
    }
    Ok(Preflight {
        sources,
        owned,
        target_dirs,
        _pins: pins,
    })
}
pub fn apply(p: &Path, expected: &str, stop: Stop) -> Result<Value> {
    apply_cancellable(p, expected, stop, || Ok(false))
}
/// Only adds cooperative cancellation; publication/ownership/resume remain 0.2.1.
pub fn apply_cancellable(
    p: &Path,
    expected: &str,
    stop: Stop,
    cancel: impl Fn() -> Result<bool>,
) -> Result<Value> {
    if cancel()? {
        return Err("cancelled_by_marker".into());
    }
    let s = Sandbox::open(p)?;
    let (r, h) = load_review(&s, expected)?;
    let mut pf = preflight(&s, &r, &h, true)?;
    let mut copied = 0;
    let mut recovered = 0;
    for (i, a) in r.actions.iter().enumerate() {
        if cancel()? {
            return Err("cancelled_by_marker".into());
        }
        if pf.owned[i].is_some() {
            recovered += 1;
            continue;
        }
        let mut attempt = 0;
        let (mut stage, stagepath) = loop {
            if attempt > 9999 {
                return Err("阶段尝试超过9999，需人工检查".into());
            }
            let path = s
                .root
                .join("control\\staging")
                .join(format!("{i:04}-{attempt:04}.part"));
            match create(&path, true) {
                Ok(f) => break (f, path),
                Err(_) if path.exists() => attempt += 1,
                Err(e) => return Err(e),
            }
        };
        let src = &mut pf.sources[i];
        src.seek(SeekFrom::Start(0)).map_err(err)?;
        let mut buffer = [0u8; 65536];
        loop {
            let n = src.read(&mut buffer).map_err(err)?;
            if n == 0 {
                break;
            }
            stage.write_all(&buffer[..n]).map_err(err)?;
            if cancel()? {
                stage.sync_all().map_err(err)?;
                return Err("cancelled_by_marker".into());
            }
            if matches!(stop,Stop::DuringCopy(x) if x==i) {
                stage.sync_all().map_err(err)?;
                return Err("测试中断：复制过程中，部分临时副本保留".into());
            }
        }
        stage.sync_all().map_err(err)?;
        if digest(&mut stage)? != (a.size, a.sha256.clone()) {
            return Err("临时副本哈希不匹配".into());
        }
        let event = Event {
            schema: "mixtape.sample-copy-stage/1".into(),
            review_sha256: h.clone(),
            action: i,
            identity: id(&stage)?,
            size: a.size,
            sha256: a.sha256.clone(),
        };
        write_json(&event_path(&s, "staged", i, attempt), &event)?;
        if matches!(stop,Stop::AfterStage(x) if x==i) {
            return Err(format!(
                "测试中断：阶段回执已同步，{}保留",
                stagepath.display()
            ));
        }
        if cancel()? {
            return Err("cancelled_by_marker".into());
        }
        publish(&stage, &pf.target_dirs[i], Path::new(&a.target))?;
        if matches!(stop,Stop::AfterPublish(x) if x==i) {
            return Err("测试中断：发布后尚未写完成回执".into());
        }
        if digest(&mut stage)? != (a.size, a.sha256.clone()) {
            return Err("发布回读不一致".into());
        }
        write_json(&event_path(&s, "committed", i, attempt), &event)?;
        pf.owned[i] = Some(stage);
        copied += 1;
    }
    Ok(
        json!({"status":"complete","review_sha256":h,"actions":r.actions.len(),"copied_this_run":copied,"verified_existing_owned":recovered,"sources_unchanged":true,"output":s.root.join("output"),"recovery":"forward_resume_no_delete","whole_original_capability_complete":false}),
    )
}
pub fn status(p: &Path, expected: &str) -> Result<Value> {
    let s = Sandbox::open(p)?;
    let (r, h) = load_review(&s, expected)?;
    let pf = preflight(&s, &r, &h, false)?;
    let complete = pf.owned.iter().filter(|f| f.is_some()).count();
    Ok(
        json!({"status":if complete==r.actions.len(){"complete"}else{"pending"},"review_sha256":h,"verified_copies":complete,"pending":r.actions.len()-complete,"audio_copies":0}),
    )
}

/// Read-only admission reuses exact original target component/layout/no-replace rules.
pub fn validate_new_targets(sandbox: &Path, targets: &[std::path::PathBuf]) -> Result<()> {
    let root = absolute(sandbox)?;
    reject_existing(&root)?;
    if targets.is_empty() || targets.len() > MAX_ACTIONS {
        return Err("action_count".into());
    }
    let mut keys = std::collections::BTreeSet::new();
    for t in targets {
        let target = absolute(t)?;
        relative(&target, &root.join("output"))?;
        reject_existing(&target)?;
        if !keys.insert(crate::normalized(target.to_str().ok_or("target_unicode")?)) {
            return Err("duplicate_target".into());
        }
    }
    validate_target_layout(targets.iter().map(|p| p.to_str().unwrap()))
}

#[cfg(test)]
mod validation_tests {
    use super::*;
    #[test]
    fn rename_record_is_nonreplacing_and_binds_the_parent_handle() {
        let (record, size) = rename_record(0x1234, std::ffi::OsStr::new("İ.wav"));
        assert_eq!(record[0], 0);
        assert_eq!(record[1], 0x1234);
        let bytes =
            unsafe { std::slice::from_raw_parts(record.as_ptr().cast::<u8>(), record.len() * 8) };
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 10);
        assert_eq!(size, 30);
        let expected: Vec<u8> = "İ.wav".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(&bytes[20..30], expected.as_slice());
    }
    #[test]
    fn file_target_cannot_be_another_targets_directory_in_either_order() {
        for paths in [
            ["C:\\sample\\output\\x", "C:\\sample\\output\\X\\child.wav"],
            ["C:\\sample\\output\\X\\child.wav", "C:\\sample\\output\\x"],
        ] {
            assert!(validate_target_layout(paths).is_err());
        }
        assert!(validate_target_layout([
            "C:\\sample\\output\\x",
            "C:\\sample\\output\\xy\\child.wav"
        ])
        .is_ok());
    }
    #[test]
    fn truncated_old_receipt_is_not_proof_and_does_not_block_valid_proof() {
        let identity = Identity {
            volume: 1,
            index: 42,
        };
        let action = Action {
            set: "A".into(),
            input_index: 1,
            source: "s".into(),
            target: "t".into(),
            identity: identity.clone(),
            size: 9,
            sha256: "hash".into(),
        };
        let event = Event {
            schema: "mixtape.sample-copy-stage/1".into(),
            review_sha256: "review".into(),
            action: 0,
            identity: identity.clone(),
            size: 9,
            sha256: "hash".into(),
        };
        assert!(!receipt_matches(b"{", "review", 0, &action, &identity).unwrap());
        let valid = serde_json::to_vec(&event).unwrap();
        assert!(receipt_matches(&valid, "review", 0, &action, &identity).unwrap());
        assert!(!receipt_matches(&valid, "other-review", 0, &action, &identity).unwrap());
        assert!(!receipt_matches(
            &valid,
            "review",
            0,
            &action,
            &Identity {
                volume: 1,
                index: 43
            }
        )
        .unwrap());
    }
    #[test]
    fn prepare_path_normalization_does_not_trim_invalid_trailing_space() {
        let source = "C:\\sample\\input\\ends ";
        let value = plan_path(source);
        assert!(
            value.is_err(),
            "prepare silently redirected a trailing-space name"
        );
    }
    #[test]
    fn reserved_superscript_devices_are_rejected() {
        for name in [
            "COM¹.wav",
            "COM²",
            "COM³.mp3",
            "LPT¹",
            "LPT².wav",
            "LPT³.wav",
        ] {
            assert!(component(name).is_err(), "accepted reserved name {name}");
        }
    }
    #[test]
    fn invalid_components_are_rejected_and_unicode_is_preserved() {
        for name in [
            "..", ".", "", "NUL.wav", "COM1.wav", "x:ads", "ends ", "ends.",
        ] {
            assert!(component(name).is_err(), "accepted {name}");
        }
        for name in ["COM10.wav", "音乐.wav", "İ.wav", "i.wav", "ß.wav", "ss.wav"] {
            assert!(component(name).is_ok(), "rejected {name}");
        }
    }
}
