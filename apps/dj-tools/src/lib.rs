//! Three independent task UIs over the existing, unchanged Rust CLI service.
//! Audio conclusions require measurements; database writes require explicit,
//! preview-bound confirmation and the protected Curator writer.
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(windows)]
pub mod native;
pub type Result<T> = std::result::Result<T, String>;
mod cover_copy;
mod cover_display;
mod cover_library;
mod database_covers;
mod cover_queue;
mod startup;
mod provided_keys;
mod file_cover;
mod recent;
mod saved_library;
mod conversion_recovery;
mod library_workflows;
mod cover_auto;
mod curation;
mod intake;
mod about;
mod icons;
mod style;
mod style_sources;
/// 只结束 rekordbox 的后台小助手（rekordboxAgent.exe）；写入前唯一一次确认后使用。
mod rb_agent;
// Q30：「入库 rekordbox」与「音乐分类」两个页面的状态与动作（只读核对；写库另受门控）。
mod rbimport;
mod classify;
/// 能力注册表：界面的唯一真源（每条能力声明范围/风险/流水线/进度/结果/门）。
pub mod capability_registry;
/// Q41：一套协议——选择→计划→确认→执行→结果→撤销；一种 `plan_token`、一种事件
/// （人话/诊断分离）、两个核心状态槽（`selection`/`session`）、一处撤销。旧动作名只做薄映射。
pub mod action_protocol;
/// 只读浏览层：rekordbox 习惯的歌单树与曲目页（不写库、不打开音频）。
mod library_view;
pub use curation::AcceptedField;
pub use style::StyleChoice;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Prepare,
    Organize,
    Health,
    /// One window over the same capability service: the left column lists every
    /// capability, including the two that are not finished yet. It adds no
    /// second implementation and does not replace the three tools above.
    Toolbox,
}
impl Tool {
    pub fn title(self) -> &'static str {
        match self {
            Self::Prepare => "坏DJ工具箱 · 音频准备",
            Self::Organize => "坏DJ工具箱 · 曲库整理",
            Self::Health => "坏DJ工具箱 · 曲库体检",
            Self::Toolbox => "坏DJ工具箱",
        }
    }
    pub fn tasks(self) -> Vec<Value> {
        match self {
            Self::Prepare => vec![
                json!({"id":"convert","label":"转换音乐"}),
                json!({"id":"cover","label":"补全封面"}),
                json!({"id":"localcheck","label":"检查音质"}),
            ],
            Self::Organize => vec![
                json!({"id":"organize","label":"标签与风格"}),
                json!({"id":"ratings","label":"星级与备注"}),
            ],
            Self::Health => vec![
                json!({"id":"audit","label":"曲库体检"}),
                json!({"id":"reviewlist","label":"待检查清单"}),
                json!({"id":"history","label":"检查记录"}),
            ],
            // Flat view of every page the unified entry can open. The grouped
            // left column is built from the capability column below.
            Self::Toolbox => vec![
                json!({"id":"audio","label":"音频准备"}),
                json!({"id":"plan","label":"开始前清单"}),
                json!({"id":"convert","label":"转换音乐"}),
                json!({"id":"cover","label":"补全封面"}),
                json!({"id":"localcheck","label":"检查音质"}),
                json!({"id":"library","label":"曲库整理"}),
                json!({"id":"organize","label":"标签与风格"}),
                json!({"id":"ratings","label":"星级与备注"}),
                json!({"id":"inspect","label":"曲库体检"}),
                json!({"id":"audit","label":"全库体检"}),
                json!({"id":"reviewlist","label":"待检查清单"}),
                json!({"id":"history","label":"检查记录"}),
                json!({"id":"rbimport","label":"入库 rekordbox"}),
                json!({"id":"classify","label":"音乐分类"}),
            ],
        }
    }
}
/// Left capability column of the unified entry. Wording is plain Chinese aimed
/// at a working DJ: every entry says what it does, and the two unfinished ones
/// say so instead of looking greyed out or pretending to work.
pub fn capability_column() -> Value {
    json!({
        "groups":[
            {"id":"prepare","label":"音频准备","page":"audio",
             "purpose":"把音乐整理成能直接上台的样子：换格式、补封面、查音质。",
             "items":[
                {"id":"plan","label":"开始前清单","page":"plan","hint":"开始之前先看这次要做什么、为什么这么挑。"},
                {"id":"convert","label":"转换音乐","page":"convert","hint":"换成设备能直接播放的格式，原文件保留。"},
                {"id":"cover","label":"补全封面","page":"cover","hint":"给缺少封面的音乐找图片，先给你核对。"},
                {"id":"localcheck","label":"检查音质","page":"localcheck","hint":"只读看看音乐是否完整、格式能不能用。"}
             ]},
            {"id":"organize","label":"曲库整理","page":"library",
             "purpose":"统一曲风标签，补齐星级和备注；写入前先备份，并且要你确认。",
             "items":[
                {"id":"organize","label":"标签与风格","page":"organize","hint":"按曲风给出标签建议，确认后创建分类歌单。"},
                {"id":"ratings","label":"星级与备注","page":"ratings","hint":"按相对能量给出星级建议，原星级保留。"}
             ]},
            {"id":"health","label":"曲库体检","page":"inspect",
             "purpose":"只读看整个曲库：哪些音乐有问题、哪些还没查、以前的记录。",
             "items":[
                {"id":"audit","label":"全库体检","page":"audit","hint":"整个曲库只读检查，不改任何文件。"},
                {"id":"reviewlist","label":"待检查清单","page":"reviewlist","hint":"只看需要你留意的音乐。"},
                {"id":"history","label":"检查记录","page":"history","hint":"回看以前保存的检查结果。"}
             ]},
            {"id":"deliver","label":"入库与分类","page":"rbimport",
             "purpose":"把整理好的音乐和分类歌单交给 rekordbox：先只读核对要写什么，写入要你确认、受写库门保护。",
             // Q42：同一能力只能有一个入口。「音乐分类」按用户定案（标签和风格 + 星级和备注 合并为一条）
             // 留在「曲库整理」组；这里不再重复挂一个同名条目——分类的写计划从那一页进。
             "items":[
                {"id":"rbimport","label":"入库 rekordbox","page":"rbimport","hint":"选出已准备好的导入集，只读核对要写什么；写入受写库门保护。"}
             ]}
        ],
        // Q30：左栏不再有「还没做好」的条目——这两个能力已经接线；
        // 仍在门控里的子步骤（写库）在各自页面里用白话讲清。
        "planned":[],
        "bottom":[
            {"id":"records","label":"记录"},
            {"id":"settings","label":"设置"}
        ]
    })
}
impl Action {
    /// Which independent tool identity owns this action inside the unified
    /// entry. The three tools keep their own gates, storage and evidence rules;
    /// the unified window only chooses the owner before running the same code.
    pub fn owner(&self) -> Tool {
        match self {
            Action::NewPreparation {}
            | Action::Convert { .. }
            | Action::ScanFiles { .. }
            | Action::ReadFileCovers { .. }
            | Action::PreviewFileCover { .. }
            | Action::SearchCover { .. }
            | Action::PreviewCover { .. } => Tool::Prepare,
            Action::Suggestions { .. }
            | Action::ReviewStyles { .. }
            | Action::CheckStyleSources { .. }
            | Action::AnalyzeOrganization { .. }
            | Action::ReviewOrganization { .. }
            | Action::PreviewOrganizationApply { .. }
            | Action::ApplyOrganization { .. }
            | Action::PreviewOrganizationRestore {}
            | Action::RestoreOrganization { .. } => Tool::Organize,
            Action::ScanLibrary { .. } => Tool::Health,
            // 智能化准备动作只属于统一入口：它们只列清单、只读检查，不写曲库。
            Action::IntakeScan { .. }
            | Action::IntakeLoad { .. }
            | Action::IntakeAutoLoad { .. }
            | Action::IntakeAddFolder { .. }
            | Action::IntakeRemoveFolder { .. }
            | Action::IntakeDiscoverFolders {}
            | Action::IntakeAddDiscoveredFolders { .. }
            | Action::Plan {}
            | Action::RbImportDiscover {}
            | Action::RbImportSelect { .. }
            | Action::RbImportPlan {}
            | Action::RbImportDbPlan { .. }
            | Action::RbImportGate {}
            | Action::ClassifyRun { .. }
            | Action::ClassifyOnline { .. }
            | Action::ClassifyResolve { .. }
            | Action::ClassifyWritePlan { .. }
            | Action::About {}
            | Action::CheckUpdates {}
            | Action::LibraryBrowse {}
            | Action::LibraryTracks { .. }
            | Action::ProtocolSelect { .. }
            | Action::ProtocolPlan { .. }
            | Action::ProtocolReview { .. }
            | Action::ProtocolApply { .. }
            | Action::ProtocolUndo { .. } => Tool::Toolbox,
            // Reading records, reading a library, looking for artwork and
            // reporting status are shared workflows: audio preparation already
            // owns them for all three tools.
            _ => Tool::Prepare,
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    ListRecent {},
    OpenRecent { id:String },
    ContinueRecent {},
    NewPreparation {},
    Discover {},
    ViewLibrary {
        playlist: Option<String>,
    },
    ViewPlaylists { playlists: Vec<String> },
    CoverPlaylists { playlists: Vec<String> },
    ScanCovers { playlists: Vec<String> },
    CompleteCovers { scan_sha256: String },
    /// Direct cover-library write for the reviewed scan: artwork files plus
    /// `djmdContent.ImagePath`. No new copies of the music are created.
    CoverLibraryWrite { scan_sha256: String },
    ScanPlaylists { playlists: Vec<String>, #[serde(default)] fresh: bool },
    BindLibrary {
        run: PathBuf,
        session_sha: String,
    }, // pinned headless recovery only
    AddFiles {
        paths: Vec<PathBuf>,
    }, // native picker or headless adapter only
    SetOutput {
        path: PathBuf,
    }, // native picker or headless adapter only
    SetKey { kind:provided_keys::Kind, path:PathBuf },
    ClearKey {},
    ReadFileCovers { selected:Vec<usize> },
    PreviewFileCover { key:usize },
    ReviewFileCover { request_id:String },
    ApplyFileCover { preview_sha256:String },
    Convert {
        selected: Vec<usize>,
        preset: String,
        #[serde(default)]
        sample_rate: Option<u32>,
        #[serde(default)]
        device: Option<huaidj_conversion_core::Device>,
    },
    Quality {
        playlist: Option<String>,
    },
    Cover {
        playlist: Option<String>,
    },
    PreviewCover {
        object_ref: String,
        candidate: usize,
    },
    SearchCover { object_ref: String },
    SearchCoverBatch {},
    ResumeCoverBatch {},
    ReviewCover { request_id: String },
    ApplyCover { preview_sha256: String },
    Suggestions { playlist: Option<String> },
    ReviewStyles { analysis_sha256: String, accepted: Vec<StyleChoice> },
    CheckStyleSources { analysis_sha256: String },
    AnalyzeOrganization { playlist: Option<String> },
    ReviewOrganization { plan_sha256: String, accepted: Vec<AcceptedField> },
    PreviewOrganizationApply { adopted_plan_sha256: String },
    ApplyOrganization { confirmation_sha256: String },
    PreviewOrganizationRestore {},
    RestoreOrganization { confirmation_sha256: String },
    ScanLibrary {
        playlist: Option<String>,
        fresh: bool,
    },
    ScanFiles {
        selected: Vec<usize>,
    },
    Status {},
    /// 只读浏览：左栗的歌单树（文件夹 + 歌单 + 真实曲目数）。不写库、不打开音频。
    LibraryBrowse {},
    /// 只读浏览：当前选中集的曲目页（真实字段；`playlists` 为空 = 整个音乐收藏）。
    LibraryTracks {
        #[serde(default)]
        playlists: Vec<String>,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        limit: Option<usize>,
        /// 列头排序：playlist（默认）/ title / artist / bpm / length / rating / added / format。
        #[serde(default)]
        sort: Option<String>,
    },
    /// Q41：选择范围（两个核心状态槽之一）。曲库来源会先在只读快照里核对歌单。
    ProtocolSelect {
        source: String,
        #[serde(default)]
        playlists: Vec<String>,
        #[serde(default)]
        tracks: Vec<String>,
    },
    /// Q41：计划（只读）——通用计划对象 + 唯一 `plan_token`。
    ProtocolPlan {
        capability: String,
        #[serde(default)]
        scope: Option<String>,
    },
    /// Q41：审阅（逐项/整体决定；冲突必停由能力在 decisions 里表达）。
    ProtocolReview {
        plan_token: String,
        #[serde(default)]
        decisions: Vec<Value>,
    },
    /// Q41：执行（先统一校验令牌；会改动东西的能力还要确认令牌与写库门）。
    ProtocolApply {
        plan_token: String,
        #[serde(default)]
        confirmation_token: Option<String>,
    },
    /// Q41：撤销（外壳实现一次；能力只登记可撤销 / 不可撤销）。
    ProtocolUndo {
        undo_id: String,
    },
    // 统一入口的「智能化准备」动作。全部只读或者只写本工具自己的运行数据目录：
    // 扫描只看文件位置和时间，清单只描述计划，红绿灯只做只读检查。
    IntakeScan {
        window: String,
        #[serde(default)]
        days: Option<u32>,
    },
    IntakeLoad {
        window: String,
        #[serde(default)]
        days: Option<u32>,
    },
    IntakeAutoLoad {
        enabled: bool,
    },
    IntakeAddFolder {
        path: PathBuf,
    },
    IntakeRemoveFolder {
        index: usize,
    },
    /// 「自动找出各平台的下载文件夹」：只读跑一次来源发现（不预选任何来源）。
    IntakeDiscoverFolders {},
    /// 把用户勾选（界面上没有任何预选）的发现来源加入来源文件夹。
    IntakeAddDiscoveredFolders {
        ids: Vec<String>,
    },
    /// 用户点过写入前的那一次确认之后：只结束 rekordbox 的后台小助手
    /// （rekordboxAgent.exe），再重新看一眼进程状态；不碰其它任何进程。
    StopRekordboxAgent {},
    Plan {},
    // Q30：「入库 rekordbox」页面。选导入集、只读核对（复用预判 + 逐行写库预览）、
    // 写库门；全部只读，唯一会写的是本工具自己的运行数据目录与导入集里的核对子目录。
    RbImportDiscover {},
    RbImportSelect {
        path: PathBuf,
    },
    RbImportPlan {},
    RbImportDbPlan {
        playlist: String,
        playlist_name: String,
    },
    RbImportGate {},
    // Q30：「音乐分类」页面。分类在本机完成（随包模型）；
    // `classify_online` 只在用户点了联网核对后采集在线证据。
    ClassifyRun {
        selected: Vec<usize>,
    },
    ClassifyOnline {
        selected: Vec<usize>,
    },
    ClassifyResolve {
        id: String,
        choice: String,
    },
    ClassifyWritePlan {
        accepted: Vec<rbimport::ClassifyChoice>,
        genre: bool,
        mytag: bool,
        comment: bool,
    },
    // 「关于」页的动作，只属于统一入口：about 只读（算当前 EXE 校验值、读运行数据
    // 目录），check_updates 只调用更新地基的 check（不下载、不安装、不联网、
    // 绝不静默更新）。两者都不写曲库、不写任何数据库。
    About {},
    CheckUpdates {},
}
#[derive(Clone)]
pub struct Active {
    pub root: PathBuf,
    pub session: Option<PathBuf>,
}
pub type ActiveJob = Arc<Mutex<Option<Active>>>;
pub struct Controller {
    pub tool: Tool,
    pub backend: PathBuf,
    pub state: PathBuf,
    pub registry: PathBuf,
    pub output: PathBuf,
    pub files: Vec<PathBuf>,
    provided_key:Option<provided_keys::Key>,
    pub library: Option<Value>,
    pub last: Option<Value>,
    pub image_preview: Option<Value>,
    recent:Option<Value>,
    reopened_task:Option<String>,
    /// 统一入口自己的只读状态：下载扫描结果、开始前清单、写库前红绿灯。
    intake:Option<Value>,
    plan:Option<Value>,
    write_gate:Option<Value>,
    /// 「自动找出各平台的下载文件夹」的只读发现结果（不预选；null = 还没跑过）。
    source_discovery:Option<Value>,
    /// 「写入前唯一一次确认」之后关闭 rekordbox 后台小助手的结果（null = 没做过）。
    agent_stop:Option<Value>,
    /// 「入库 rekordbox」页面的状态：选中的导入集、只读核对、逐行预览、写库门。
    rbimport:Option<Value>,
    /// 「音乐分类」页面的状态：逐个曲目的真实裁决对象 + 可审阅的写计划。
    classify:Option<classify::State>,
    /// 只读浏览层的状态：歌单树 + 最近一页曲目（都来自已读到的曲库快照）。
    browse:Option<Value>,
    /// Q41 的两个核心状态槽（选择集 / 会话）与能力私有状态；界面只读它，不另立一套。
    pub protocol:action_protocol::Protocol,
    /// 「关于」页与「检查更新」的状态；只出现在统一入口的视图里。
    about_info:Option<Value>,
    update_status:Option<Value>,
    pub active: ActiveJob,
    pub cancel: Arc<AtomicBool>,
}
impl Controller {
    pub fn new(tool: Tool, backend: PathBuf, state: PathBuf) -> Result<Self> {
        data_directory(&state)?;
        fs::create_dir_all(&state).map_err(|e| e.to_string())?;
        Ok(Self {
            tool,
            backend,
            state: state.clone(),
            registry: state.clone(),
            output: state.join("已转换"),
            files: vec![],
            provided_key:None,
            library: None,
            last: None,
            image_preview: None,
            recent:None,
            reopened_task:None,
            intake:None,
            plan:None,
            write_gate:None,
            source_discovery:None,
            agent_stop:None,
            rbimport:None,
            classify:None,
            browse:None,
            protocol:action_protocol::Protocol::new(),
            about_info:None,
            update_status:None,
            active: Arc::new(Mutex::new(None)),
            cancel: Arc::new(AtomicBool::new(false)),
        })
    }
    fn job(&self, base: &Path) -> Result<PathBuf> {
        data_directory(base)?;
        huaidj_conversion_outcome::validate_local_path(base)?;
        huaidj_identity_cover::source_index::no_links(base)?;
        let p = base.join(format!(
            "task-{}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos(),
            std::process::id()
        ));
        fs::create_dir_all(&p).map_err(|e| e.to_string())?;
        Ok(p)
    }
    /// 加进本次处理清单（Q41 的「收进来」执行步骤与旧动作共用这一处）。
    fn add_files(&mut self, paths: Vec<PathBuf>) -> Result<()> {
        let mut added = vec![];
        for p in paths {
            huaidj_conversion_outcome::validate_local_path(&p)?;
            huaidj_identity_cover::source_index::no_links(&p)?;
            if !p.is_file() {
                return Err("选择的音乐暂时不可读".into());
            }
            if !self.files.contains(&p) && !added.contains(&p) {
                added.push(p);
            }
        }
        if !added.is_empty() {
            self.files.extend(added);
            self.plan=None;
            if self.last.as_ref().is_some_and(|r| r["adapter_task"] == "convert" && r["conversion_retryable"] == true) {
                // A new selection starts a separate batch. The signed
                // unfinished task stays available in recent records.
                self.last = None;
                self.reopened_task = None;
            }
        }
        Ok(())
    }

    /// Q41：计划步骤的只读取材——总数与证据全部来自只读来源，这里绝不执行任何动作。
    fn protocol_scope(&self, entry: &capability_registry::Capability) -> Result<(u64, Value)> {
        let selection = &self.protocol.selection;
        if selection.count > 0 {
            return Ok((selection.count, json!({
                "source": selection.source,
                "playlists": selection.playlists,
                "measured_by": "执行时逐项核对",
                "read_only": true,
            })));
        }
        if !self.files.is_empty() {
            return Ok((self.files.len() as u64, json!({
                "source": "本次音乐",
                "measured_by": "执行时逐项核对",
                "read_only": true,
            })));
        }
        Err(format!("「{}」还没有可用的范围：先在左边挑歌单或音乐收藏，或者先添加音乐。", entry.name))
    }

    /// Q41：执行——先过协议校验（令牌/确认/写库门/幂等），再由既有后端干活。
    fn protocol_apply(&mut self, plan_token:&str, confirmation:Option<&str>, emit:&dyn Fn(Value)) -> Result<()> {
        let known=self.protocol.plan_for_token(plan_token).cloned()
            .ok_or_else(|| action_protocol::ProtocolError::token_failed("plan_token_unknown"))?;
        // 写库门由外壳统一给（用户设置 + 前置检查）；看库门默认关，看不清就当关着。
        let gate_open=self.write_gate.as_ref()
            .and_then(|g|g.get("write_allowed"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if matches!(known.risk.as_str(),"写曲库") && gate_open {
            return Err("写库这一步还没有接进这条协议：请先用该功能页面里的既有入口写入（计划与令牌已经记下）。".into());
        }
        let plan=self.protocol.begin_apply(plan_token,confirmation,gate_open)?;
        match plan.capability.as_str() {
            // 只读能力：真的读一遍已经读到的曲库资料（不打开音频、不写库、可随时停止）。
            "health" => self.protocol_health_readpass(&plan,emit)?,
            // 「收进来」= 把选中的音乐收进本次处理清单（不动曲库；副本由既有转换链生成）。
            "bring_in" => {
                let paths=self.protocol_bring_in_paths(&plan)?;
                let count=paths.len();
                self.add_files(paths)?;
                let result=self.protocol.finish(count as u64,vec![],"在右侧挑好输出格式，再按「收进来」生成副本；原文件和曲库都不动。",true)?;
                emit(result);
            }
            _ => {
                let item=action_protocol::FailedItem::new(
                    "整批",
                    "这一步会改动 rekordbox 曲库，写库入口还没有挂到这条协议上",
                    "先用该功能页面里的既有入口写入；这条协议已经记住计划与令牌",
                );
                let result=self.protocol.finish(0,vec![item],"写库入口接进协议后，用同一个计划再执行一次。",true)?;
                emit(result);
            }
        }
        Ok(())
    }

    /// 「收进来」要收哪些：优先当前选中集里的文件，其次列表里正在显示的这一页曲目。
    fn protocol_bring_in_paths(&self, plan:&action_protocol::Plan) -> Result<Vec<PathBuf>> {
        let selected: Vec<PathBuf>=self.protocol.selection.tracks.iter().map(PathBuf::from).collect();
        if !selected.is_empty() {
            return Ok(selected);
        }
        let from_library: Vec<PathBuf>=self.browse.as_ref()
            .and_then(|b|b["tracks"]["tracks"].as_array())
            .map(|rows|rows.iter().filter_map(|r|r["path"].as_str()).map(PathBuf::from).collect())
            .unwrap_or_default();
        if from_library.is_empty() {
            return Err(format!("「{}」需要先把要处理的音乐选出来：从曲库里选几首，或者添加本地文件。",plan.name));
        }
        Ok(from_library)
    }

    /// 只读体检：按计划声明的总数逐项核对，进度单调、可随时停止，已完成项保留。
    fn protocol_health_readpass(&mut self, plan:&action_protocol::Plan, emit:&dyn Fn(Value)) -> Result<()> {
        let playlists=self.protocol.selection.playlists.clone();
        let total=plan.total;
        let mut offset=0usize;
        let mut current=0u64;
        let mut ok=0u64;
        let mut flagged=vec![];
        'outer: while current<total {
            if action_protocol::stop_requested(&self.cancel) { break }
            let page=library_view::tracks(self,&playlists,offset,library_view::MAX_PAGE,"playlist")?;
            let rows=page["tracks"].as_array().cloned().unwrap_or_default();
            if rows.is_empty() { break }
            for row in rows {
                if action_protocol::stop_requested(&self.cancel) { break 'outer }
                current+=1;
                let title=row["title"].as_str().unwrap_or("未命名曲目").to_owned();
                let event=self.protocol.progress(current,&format!("第 {} 首：{}",current,title))?;
                emit(event);
                match health_verdict(&row) {
                    None => ok+=1,
                    Some((human,next)) => {
                        // 只列出前 50 首同类问题，避免结果卡被几千条淹没（总数照实写在汇总里）。
                        if flagged.len()<50 { flagged.push(action_protocol::FailedItem::new(title,human,next)); }
                    }
                }
            }
            offset+=library_view::MAX_PAGE;
        }
        let stopped=action_protocol::stop_requested(&self.cancel);
        let next=if stopped {
            "停在了你按停止的地方：已完成的部分保留，接着跑一次就能看全。"
        } else {
            "在列表里按「缺封面 / 未打星 / 没测速」过滤，逐首处理；再跑一次就能看到变化。"
        };
        let result=self.protocol.finish(ok,flagged,next,false)?;
        emit(result);
        Ok(())
    }

    pub fn snapshot(&self) -> Value {
        json!({"tool":self.tool,"title":self.tool.title(),"tasks":self.tool.tasks(),"files":self.files.iter().enumerate().map(|(n,p)|json!({"key":n,"path":p,"name":p.file_name().unwrap_or_default().to_string_lossy(),"format_hint":p.extension().unwrap_or_default().to_string_lossy().to_uppercase(),"format_verified":false,"cover":"未检查","quality":"未检查"})).collect::<Vec<_>>(),"provided_key":self.provided_key.as_ref().map(|k|k.display()),"output":self.output,"library":self.library.as_ref().map(project_report),"browse":self.browse.clone(),"protocol":self.protocol.value(),"report":self.last.as_ref().map(project_report),"image_preview":self.image_preview,"cover_thumbnails":cover_display::snapshot(self),"recent":self.recent,"reopened_task":self.reopened_task,"production_writer":matches!(self.tool,Tool::Organize),"automatic_database_write":false,"explicit_database_confirmation_required":true})
    }
    fn selected(&self, selected: &[usize]) -> Result<Vec<PathBuf>> {
        if selected.is_empty() {
            return Err("请先选择本次要处理的音乐".into());
        }
        let mut unique = std::collections::BTreeSet::new();
        selected
            .iter()
            .map(|n| {
                if !unique.insert(*n) {
                    return Err("重复的选择，请重新选择音乐".into());
                }
                self.files
                    .get(*n)
                    .cloned()
                    .ok_or("所选音乐已变化，请重新选择".into())
            })
            .collect()
    }
    fn library_binding(&self) -> Result<Vec<String>> {
        let q = self
            .library
            .as_ref()
            .ok_or("尚未读取曲库，请先重新检测来源")?;
        Ok(vec![
            "--run".into(),
            q["rekordbox_session"]
                .as_str()
                .ok_or("曲库读取未完成")?
                .into(),
            "--session-sha".into(),
            q["rekordbox_session_sha256"]
                .as_str()
                .ok_or("曲库资料尚未核验")?
                .into(),
        ])
    }
    /// The unified entry runs every action under the identity that already
    /// owns it, so no existing gate, job directory or evidence rule is
    /// re-implemented or relaxed. The three tools call this directly.
    pub fn perform(&mut self, action: Action, emit: &dyn Fn(Value)) -> Result<Value> {
        if !matches!(self.tool, Tool::Toolbox) {
            return self.perform_owned(action, emit);
        }
        let shell = self.tool;
        let owner = action.owner();
        self.tool = owner;
        let result = self.perform_owned(action, emit);
        self.tool = shell;
        let about_info = self.about_info.clone();
        let update_status = self.update_status.clone();
        result.map(|mut view| {
            view["tool"] = json!(shell);
            view["title"] = json!(shell.title());
            view["tasks"] = json!(shell.tasks());
            // Additive, unified entry only: the three single tools keep the
            // exact view fields they already shipped.
            view["intake"] = json!({
                "settings": intake::settings_snapshot(&*self),
                "scan": self.intake.clone(),
                "plan": self.plan.clone(),
                "write_gate": self.write_gate.clone(),
                "discovery": self.source_discovery.clone(),
                "agent_stop": self.agent_stop.clone(),
                "scan_performed": self.intake.is_some()
            });
            // Q30：两个新页面自己的状态（只读核对 / 分类结果），只在统一入口出现。
            view["rbimport"] = json!(self.rbimport);
            view["classify"] = json!(classify::report(self));
            // 「关于」页与检查更新的状态；没查过时都是 null，界面据此显示默认文案。
            view["about"] = about_info.unwrap_or(Value::Null);
            view["update_status"] = update_status.unwrap_or(Value::Null);
            view
        })
    }
    fn perform_owned(&mut self, action: Action, emit: &dyn Fn(Value)) -> Result<Value> {
        let _recovery_keys=if matches!(&action,Action::ApplyFileCover{..}|Action::ApplyCover{..}|Action::CompleteCovers{..}) {recent::guard_reopened(self)?}else{vec![]};
        // Refresh authenticated historical quality through its saved evidence.
        // Backend status is a workflow observation and does not retain the measurements.
        if matches!(&action, Action::Status {})
            && self.last.as_ref().is_some_and(|r| {
                r["source_mode"] == "library"
                    && r["recent_opened"]["verified"] == true
                    && r["recent_opened"]["readonly_backend_compatibility"]["mode"]
                        == "authenticated_historical_library_quality_readonly"
            })
        {
            let id = self.reopened_task.clone().ok_or("历史检查记录未绑定")?;
            recent::open(self, &id, emit)?;
            return Ok(self.snapshot());
        }
        let local_cache=match &action {
            Action::ScanFiles{selected} if matches!(self.tool,Tool::Prepare)=>recent::local_quality_cache(self,&self.selected(selected)?)?,
            _=>None,
        };
        if let Some(cache)=&local_cache {cache.check()?;}
        let recovery=matches!(&action,Action::ListRecent{}|Action::OpenRecent{..});
        let before=self.last.clone();
        let result=self.perform_inner_with_local_cache(action,emit,local_cache.as_ref());
        if let Some(cache)=&local_cache {cache.check()?;}
        if !recovery && self.last!=before {
            self.reopened_task=None;
            if let Some(r)=self.last.as_mut(){r.as_object_mut().map(|m|m.remove("recent_opened"));}
            recent::checkpoint(self)?;
            recent::activate_conversion(self)?;
        }
        if let Some(cache)=&local_cache {cache.check()?;}
        let result=result.map(|_|self.snapshot());
        if let Some(cache)=&local_cache {cache.check()?;}
        result
    }
    fn perform_inner(&mut self, action: Action, emit: &dyn Fn(Value)) -> Result<Value> {
        self.perform_inner_with_local_cache(action,emit,None)
    }
    fn perform_inner_with_local_cache(&mut self, action: Action, emit: &dyn Fn(Value), local_cache: Option<&recent::LocalQualityCache>) -> Result<Value> {
        let shown_image = if matches!(&action,Action::ListRecent{}|Action::OpenRecent{..}) {self.image_preview.clone()} else {self.image_preview.take()};
        let cover_action = matches!(&action, Action::Cover { .. });
        match action {
            Action::NewPreparation {} => {
                if !matches!(self.tool,Tool::Prepare){return Err("请使用音频准备工具开始新的处理".into());}
                self.plan=None;
                // Keep saved recovery records and every input/output file. Only
                // detach the current view from its frozen retry scope.
                self.last=None;self.reopened_task=None;self.image_preview=None;
                return Ok(self.snapshot());
            }
            Action::ListRecent {} => {recent::list(self)?;return Ok(self.snapshot());}
            Action::OpenRecent {id} => {recent::open(self,&id,emit)?;return Ok(self.snapshot());}
            Action::ContinueRecent {} => {recent::resume(self,emit)?;}
            Action::SetKey {kind,path} => {
                if matches!(self.tool,Tool::Organize){return Err("这个工具不读取歌曲密钥".into());}
                self.provided_key=Some(provided_keys::Key::open(kind,&path)?);return Ok(self.snapshot());
            }
            Action::ClearKey {} => {self.provided_key=None;return Ok(self.snapshot());}
            Action::ReadFileCovers {selected} => {
                if !matches!(self.tool,Tool::Prepare){return Err("本地封面请使用音频准备工具".into());}
                let paths=self.selected(&selected)?;
                let (mut args,_pins)=provided_keys::args(self.provided_key.as_ref())?;
                let root=self.job(&self.state.join("处理记录"))?;
                for p in paths{args.extend(["--source".into(),p.to_string_lossy().into_owned()]);}
                self.last=Some(self.call("file-covers",&root,&args,emit)?);
            }
            Action::PreviewFileCover {key} => {self.image_preview=Some(file_cover::preview(self,key)?);}
            Action::ReviewFileCover {request_id} => {
                let image=shown_image.ok_or("请先查看本地图片")?;
                if image["request_id"]!=request_id{return Err("图片预览已变化，请重新查看".into());}
                self.last=Some(file_cover::prepare(self,&image,emit)?);self.image_preview=Some(image);
            }
            Action::ApplyFileCover {preview_sha256} => {self.last=Some(file_cover::apply(self,&preview_sha256,emit)?);}
            Action::AddFiles { paths } => {
                self.add_files(paths)?;
                return Ok(self.snapshot());
            }
            Action::SetOutput { path } => {
                huaidj_conversion_outcome::validate_local_path(&path)?;
                huaidj_identity_cover::source_index::no_links(&path)?;
                self.output = path;
                return Ok(self.snapshot());
            }
            Action::Convert { selected, preset, sample_rate, device } => {
                if !matches!(self.tool, Tool::Prepare) {
                    return Err("转换仅在音频准备工具执行".into());
                }
                if !huaidj_prepare_cli::desktop::PRESETS
                    .iter()
                    .any(|(name, _)| *name == preset)
                {
                    return Err("当前版本不支持这个输出格式".into());
                }
                let options:huaidj_conversion_core::native::Options=serde_json::from_value(json!({"backend":"native_shared","preset":&preset,"sample_rate":sample_rate,"device":device,"cover_policy":"preserve","analyze_quality":false})).map_err(|_|"转换设置无效".to_owned())?;
                options.validate().map_err(|e|e.to_string())?;
                let paths = self.selected(&selected)?;
                let (key_args,_key_pins)=provided_keys::args(self.provided_key.as_ref())?;
                let root = self.job(&self.output)?;
                let mut args = vec!["--preset".into(), preset];
                if let Some(rate)=sample_rate {args.extend(["--sample-rate".into(),rate.to_string()]);}
                if let Some(device)=device {args.extend(["--device".into(),serde_json::to_value(device).map_err(|e|e.to_string())?.as_str().ok_or("无效设备")?.to_owned()]);}
                args.extend(key_args);
                for p in paths {
                    args.extend(["--source".into(), p.to_string_lossy().into_owned()]);
                }
                emit(json!({"phase":"preparing","message":"正在核对本次转换计划；原件保持只读"}));
                let preview = self.call("prepare", &root, &args, emit)?;
                let _dir = preview["preview"]
                    .as_str()
                    .ok_or("转换计划未完成，请查看处理记录")?;
                let _sha = preview["preview_sha256"]
                    .as_str()
                    .ok_or("转换计划缺少校验记录")?;
                if self.cancel.load(Ordering::SeqCst) {
                    let mut held = preview;
                    held["status"] = json!("cancelled_before_apply");
                    held["adapter_task"] = json!("convert");
                    held["summary_text"] =
                        json!("已在转换前停止；尚未生成音频副本，准备记录保留。");
                    self.last = Some(held);
                } else {
                    let mut saved=preview.clone();saved["adapter_task"]=json!("convert");
                    self.last=Some(saved);recent::checkpoint(self)?;
                    emit(json!({"phase":"running","message":"正在转换并检查新副本"}));
                    let result = conversion_recovery::apply(self,&preview,&root,emit)?;
                    emit(json!({"phase":"exporting","message":"正在整理并核对转换好的音乐"}));
                    self.last = Some(result);
                }
            }
            Action::Discover {} => {
                let root = self.job(&self.state.join("发现记录"))?;
                let q = self.call(
                    "rekordbox",
                    &root,
                    &[
                        "--state-root".into(),
                        self.registry.to_string_lossy().into_owned(),
                    ],
                    emit,
                );
                let q=match q {
                    Ok(q)=>q,
                    Err(error)=>match saved_library::restore(self,&error,emit) {
                        Ok(Some(q))=>q,
                        Ok(None)=>return Err(error),
                        Err(saved_error)=>return Err(format!("{error}；{saved_error}。原记录保留")),
                    }
                };
                self.library = Some(q);
                if self.library.as_ref().is_some_and(|q|q["automatic_library_restore"]!=true) {saved_library::remember(self)?;}
                cover_queue::restore(self, emit)?;
            }
            Action::BindLibrary { run, session_sha } => {
                let root = self.job(&self.state.join("发现记录"))?;
                self.library = Some(self.call(
                    "status",
                    &root,
                    &[
                        "--run".into(),
                        run.to_string_lossy().into_owned(),
                        "--session-sha".into(),
                        session_sha,
                    ],
                    emit,
                )?);
                saved_library::remember(self)?;
                cover_queue::restore(self, emit)?;
            }
            Action::ViewLibrary { playlist } => {
                let root = self.job(&self.state.join("发现记录"))?;
                let mut params = self.library_binding()?;
                scope(&mut params, playlist.as_deref());
                let mut library = self.call("rekordbox-scope", &root, &params, emit)?;
                retain_saved_library_source(self.library.as_ref(), &mut library);
                self.library = Some(library);
                saved_library::remember(self)?;
            }
            Action::ViewPlaylists { playlists } => {library_workflows::view(self,&playlists,emit)?;}
            Action::CoverPlaylists { playlists } => {library_workflows::cover(self,&playlists,emit)?;}
            Action::ScanCovers { playlists } => {cover_auto::scan(self,&playlists,emit)?;}
            Action::CompleteCovers { scan_sha256 } => {cover_auto::complete(self,&scan_sha256,emit)?;}
            Action::CoverLibraryWrite { scan_sha256 } => {cover_library::write(self,&scan_sha256,emit)?;}
            Action::ScanPlaylists { playlists, fresh } => {library_workflows::scan(self,&playlists,fresh,emit)?;}
            Action::Quality { playlist } | Action::Cover { playlist } => {
                if cover_action && cover_queue::restore_scope(self, playlist.as_deref(), emit)? {
                    // Older signed scopes predate the database-artwork index.
                    // Enrich only when the user reads this same scope, then save
                    // a new binding so reopening does not recopy the pictures.
                    if !self.cancel.load(Ordering::SeqCst)
                        && self.last.as_ref().is_some_and(|r|!r["database_artwork_index"].is_object())
                    {
                        let mut restored=self.last.clone().ok_or("封面清单尚未恢复")?;
                        database_covers::append(self,&mut restored)?;
                        self.last=Some(restored);
                        cover_queue::checkpoint(self)?;
                    }
                    *self.active.lock().map_err(|_| "任务状态不可用")? = None;
                    return Ok(self.snapshot());
                }
                let root = self.job(&self.state.join("处理记录"))?;
                let mut params = self.library_binding()?;
                scope(&mut params, playlist.as_deref());
                let mut result = self.call(
                    if cover_action {
                        "history-auto"
                    } else {
                        "quality-auto"
                    },
                    &root,
                    &params,
                    emit,
                )?;
                if cover_action && !self.cancel.load(Ordering::SeqCst) {
                    let session = result["history_session"]
                        .as_str()
                        .ok_or("封面线索任务尚未保存")?;
                    let index = self.call(
                        "history-local-index",
                        &root,
                        &["--run".into(), session.into()],
                        emit,
                    )?;
                    result["local_index"] = index;
                }
                result["adapter_task"] = json!(if cover_action { "cover" } else { "reviewlist" });
                result["adapter_playlist_id"] = json!(playlist);
                if cover_action {result["adapter_database_sha256"] = self.library.as_ref().map(|q|q["database_sha256"].clone()).unwrap_or(Value::Null);}
                if cover_action && !self.cancel.load(Ordering::SeqCst) {database_covers::append(self,&mut result)?;}
                self.last = Some(result);
            }
            Action::SearchCover { object_ref } => {
                if !matches!(self.tool, Tool::Prepare) {return Err("联网封面在音频准备工具中查找".into());}
                let mut report=self.last.clone().ok_or("请先读取封面清单")?;
                if report["adapter_task"]!="cover" || report.get("outputs").is_some() {return Err("当前封面清单已变化，请重新读取".into());}
                let session=report["history_session"].as_str().ok_or("封面清单尚未保存")?.to_owned();
                let root=Path::new(&session).parent().ok_or("封面任务目录缺失")?.to_path_buf();
                let result=self.call("cover-search",&root,&["--run".into(),session,"--track-id".into(),object_ref.clone(),"--route".into(),"direct".into(),"--inspect-duration".into(),"yes".into()],emit)?;
                let online=&result["online_cover"];
                let entry=report["local_index"]["entries"].as_array_mut().and_then(|a|a.iter_mut().find(|e|e["object_ref"]==object_ref)).ok_or("曲目不在当前范围")?;
                let items=entry["candidates"].as_array_mut().ok_or("封面清单缺失")?;
                // Replace presentation of prior online candidates, never overwrite
                // their immutable provider result or the old history decisions.
                items.retain(|c|c.get("online_source").is_none());
                for candidate in online["candidates"].as_array().into_iter().flatten().filter(|c|c["state"]=="review_required") {
                    items.push(json!({"state":"review_required","image":candidate["image"],"candidate":candidate,"online_source":{"root":root,"session":result["session"],"result_sha256":result["online_result_sha256"],"request_sha256":result["online_request_sha256"],"object_ref":object_ref,"duration_observation":result["duration_observation"]},"verified_identifier":false,"eligible":false}));
                }
                entry["online_status"]=online["status"].clone();entry["online_providers"]=online["providers"].clone();
                report["local_index"]["ready_images"]=json!(report["local_index"]["entries"].as_array().into_iter().flatten().flat_map(|e|e["candidates"].as_array().into_iter().flatten()).filter(|c|c["state"]=="review_required").count());
                report["summary_text"]=result["summary_text"].clone();report["online_search"]=result;self.last=Some(report);
            }
            Action::SearchCoverBatch {} => {cover_queue::search(self, false, emit)?;}
            Action::ResumeCoverBatch {} => {cover_queue::search(self, true, emit)?;}
            Action::PreviewCover {
                object_ref,
                candidate,
            } => {
                if !matches!(self.tool, Tool::Prepare) {
                    return Err("封面线索在音频准备工具中查看".into());
                }
                let report = self.last.as_ref().ok_or("请先查找本地封面")?;
                let entries = report["local_index"]["entries"]
                    .as_array()
                    .ok_or("本地封面线索尚未取得")?;
                let matched = entries
                    .iter()
                    .filter(|row| row["object_ref"] == object_ref)
                    .collect::<Vec<_>>();
                if matched.len() != 1 {
                    return Err("这条线索的曲目身份待核对".into());
                }
                let image = matched[0]["candidates"]
                    .as_array()
                    .and_then(|rows| rows.get(candidate))
                    .ok_or("封面线索已变化，请重新查找")?;
                let path = Path::new(
                    image["image"]["path"]
                        .as_str()
                        .ok_or("这张图片还不能读取")?,
                );
                huaidj_audio_prepare::validate_owned_output(&self.state, path)?;
                let pin = huaidj_audio_prepare::ReadOnlyFile::open(path)?;
                if pin.fact()["sha256"] != image["image"]["sha256"] {
                    return Err("图片内容已变化，请重新查找".into());
                }
                let bytes = pin.raw_limit(8 * 1024 * 1024)?;
                let (mime, width, height) = huaidj_identity_cover::validate_image(&bytes)
                    .ok_or("这张图片未通过格式检查")?;
                pin.check()?;
                self.image_preview = Some(
                    json!({"request_id":SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos().to_string(),"object_ref":object_ref,"candidate":candidate,"sha256":image["image"]["sha256"],"width":width,"height":height,"url":format!("data:{mime};base64,{}",base64::engine::general_purpose::STANDARD.encode(bytes)),"online_source":image["online_source"],"metadata_support":image["candidate"]["metadata_support"],"candidate_metadata":image["candidate"],"front_role_verified":false,"verified_identifier":false,"embedded_in_audio":false,"original_library_write":false}),
                );
            }
            Action::ReviewCover { request_id } => {
                let image = shown_image.ok_or("请先查看并确认当前图片")?;
                if image["request_id"] != request_id {
                    return Err("显示的图片已变化，请重新查看后确认".into());
                }
                self.last = Some(cover_copy::prepare(self, &image, emit)?);
                self.image_preview = Some(image);
            }
            Action::ApplyCover { preview_sha256 } => {
                self.last = Some(cover_copy::apply(self, &preview_sha256, emit)?);
            }
            Action::Suggestions { playlist } => {
                if !matches!(self.tool, Tool::Organize) {
                    return Err("整理建议在曲库整理工具中查看".into());
                }
                let root=self.job(&self.state.join("发现记录"))?;
                let mut args=self.library_binding()?;scope(&mut args,playlist.as_deref());
                self.library=Some(self.call("rekordbox-scope",&root,&args,emit)?);
                self.last=Some(style::analyze(self,playlist.as_deref(),emit)?);
            }
            Action::ReviewStyles { analysis_sha256, accepted } => {
                if !matches!(self.tool,Tool::Organize) {return Err("请在曲库整理工具中核对风格。".into());}
                self.last=Some(style::adopt(self,&analysis_sha256,&accepted,emit)?);
            }
            Action::CheckStyleSources { analysis_sha256 } => {
                if !matches!(self.tool,Tool::Organize){return Err("请在曲库整理工具中核实来源。".into());}
                let playlist=self.last.as_ref().ok_or("请先分析音乐风格")?["adapter_playlist_id"].as_str().map(str::to_owned);
                let root=self.job(&self.state.join("发现记录"))?;let mut args=self.library_binding()?;scope(&mut args,playlist.as_deref());
                self.library=Some(self.call("rekordbox-scope",&root,&args,emit)?);
                self.last=Some(style_sources::continue_sources(self,&analysis_sha256,emit)?);
            }
            Action::AnalyzeOrganization { playlist } => {
                if !matches!(self.tool, Tool::Organize) {
                    return Err("星级与备注请使用曲库整理工具。".into());
                }
                let root = self.job(&self.state.join("发现记录"))?;
                let mut args = self.library_binding()?;
                scope(&mut args, playlist.as_deref());
                self.library = Some(self.call("rekordbox-scope", &root, &args, emit)?);
                self.last = Some(curation::analyze(self, playlist.as_deref(), emit)?);
            }
            Action::ReviewOrganization { plan_sha256, accepted } => {
                if !matches!(self.tool, Tool::Organize) {
                    return Err("请在曲库整理工具中核对建议。".into());
                }
                self.last = Some(curation::adopt(self, &plan_sha256, &accepted, emit)?);
            }
            Action::PreviewOrganizationApply { adopted_plan_sha256 } => {
                if !matches!(self.tool,Tool::Organize){return Err("请在曲库整理工具中应用建议。".into());}
                self.last=Some(curation::preview_write(self,"apply",Some(&adopted_plan_sha256),emit)?);
            }
            Action::ApplyOrganization { confirmation_sha256 } => {
                if !matches!(self.tool,Tool::Organize){return Err("请在曲库整理工具中确认应用。".into());}
                self.last=Some(curation::write(self,"apply",&confirmation_sha256,emit)?);
            }
            Action::PreviewOrganizationRestore {} => {
                if !matches!(self.tool,Tool::Organize){return Err("请在曲库整理工具中撤销本次整理。".into());}
                self.last=Some(curation::preview_write(self,"restore",None,emit)?);
            }
            Action::RestoreOrganization { confirmation_sha256 } => {
                if !matches!(self.tool,Tool::Organize){return Err("请在曲库整理工具中确认撤销。".into());}
                self.last=Some(curation::write(self,"restore",&confirmation_sha256,emit)?);
            }
            Action::ScanLibrary { playlist, fresh } => {
                if !matches!(self.tool, Tool::Health) {
                    return Err("全库检测请使用全库体检工具".into());
                }
                let root = self.job(&self.state.join("处理记录"))?;
                let mut args = self.library_binding()?;
                scope(&mut args, playlist.as_deref());
                let q = self.call("quality-auto", &root, &args, emit)?;
                let mut params = vec![
                    "--run".into(),
                    q["quality_session"]
                        .as_str()
                        .ok_or("检测清单未完成")?
                        .into(),
                ];
                scope(&mut params, playlist.as_deref());
                params.extend(if fresh || q["initial_library"] == true {
                    vec!["--fresh".into(), "yes".into()]
                } else {
                    vec!["--cache-only".into(), "yes".into()]
                });
                let (key_args,_key_pins)=provided_keys::args(self.provided_key.as_ref())?;
                params.extend(key_args);
                let mut result = self.call("quality-scan", &root, &params, emit)?;
                user_scan_summary(&mut result);
                result["adapter_task"] = json!("audit");
                result["adapter_playlist_id"] = json!(playlist);
                self.last = Some(result);
            }
            Action::ScanFiles { selected } => {
                if !matches!(self.tool, Tool::Prepare) {
                    return Err("当前来源检测仅在音频准备工具中执行".into());
                }
                let (mut args,_key_pins)=provided_keys::args(self.provided_key.as_ref())?;
                let root = self.job(&self.state.join("处理记录"))?;
                for p in self.selected(&selected)? {
                    args.extend(["--source".into(), p.to_string_lossy().into_owned()]);
                }
                if let Some(cache)=local_cache {cache.check()?;args.extend(["--cache".into(),cache.path.to_string_lossy().into_owned()]);}
                let result = self.call("scan", &root, &args, emit);
                if let Some(cache)=local_cache {cache.check()?;}
                let mut result=result?;
                user_scan_summary(&mut result);
                result["adapter_task"] = json!("localcheck");
                self.last = Some(result);
            }
            Action::IntakeScan { window, days } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("查找下载的音乐在统一入口里使用".into());}
                let window=intake::Window::parse(&window,days)?;
                self.intake=Some(intake::scan_view(self,window)?);
            }
            Action::IntakeLoad { window, days } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("从下载里载入音乐在统一入口里使用".into());}
                let window=intake::Window::parse(&window,days)?;
                let report=intake::load(self,window)?;
                self.plan=None;self.intake=Some(report);
            }
            Action::IntakeAutoLoad { enabled } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("自动载入设置只在统一入口里可用".into());}
                intake::set_auto_load(self,enabled)?;
            }
            Action::IntakeAddFolder { path } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("添加来源文件夹只在统一入口里可用".into());}
                intake::add_folder(self,path)?;
            }
            Action::IntakeRemoveFolder { index } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("移除来源文件夹只在统一入口里可用".into());}
                intake::remove_folder(self,index)?;
            }
            Action::IntakeDiscoverFolders {} => {
                if !matches!(self.tool,Tool::Toolbox){return Err("自动找出下载文件夹在统一入口里使用".into());}
                intake::discover_folders(self)?;
            }
            Action::IntakeAddDiscoveredFolders { ids } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("加入来源文件夹只在统一入口里可用".into());}
                intake::add_discovered(self,&ids)?;
            }
            Action::StopRekordboxAgent {} => {
                // 用户确认后的显式动作：只按「名字 + 安装路径」双重匹配结束
                // rekordbox 的后台小助手，不碰主程序或别的进程（见 rb_agent.rs）。
                self.agent_stop=Some(intake::stop_rekordbox_agent()?);
            }
            Action::Plan {} => {
                if !matches!(self.tool,Tool::Toolbox){return Err("开始前的清单在统一入口里查看".into());}
                let plan=intake::plan(self)?;
                self.write_gate=Some(plan["write_gate"].clone());
                self.plan=Some(plan);
            }
            // Q30：「入库 rekordbox」页面（全部只读核对；写入由写库门与用户确认控制）。
            Action::RbImportDiscover {} => {
                if !matches!(self.tool,Tool::Toolbox){return Err("查找导入集只在统一入口里可用".into());}
                rbimport::discover(self)?;
            }
            Action::RbImportSelect { path } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("选择导入集只在统一入口里可用".into());}
                rbimport::select(self,&path)?;
            }
            Action::RbImportPlan {} => {
                if !matches!(self.tool,Tool::Toolbox){return Err("核对导入集只在统一入口里可用".into());}
                rbimport::plan(self,emit)?;
            }
            Action::RbImportDbPlan { playlist, playlist_name } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("写库预览只在统一入口里可用".into());}
                rbimport::db_plan(self,&playlist,&playlist_name,emit)?;
            }
            Action::RbImportGate {} => {
                if !matches!(self.tool,Tool::Toolbox){return Err("写库门只在统一入口里可用".into());}
                rbimport::gate(self,emit)?;
            }
            // Q30：「音乐分类」页面（本机模型 + 可选在线证据；写入只出计划）。
            Action::ClassifyRun { selected } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("音乐分类只在统一入口里可用".into());}
                classify::run(self,&selected,None,emit)?;
            }
            Action::ClassifyOnline { selected } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("联网核对只在统一入口里可用".into());}
                classify::online(self,&selected,emit)?;
            }
            Action::ClassifyResolve { id, choice } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("冲突选边只在统一入口里可用".into());}
                classify::resolve(self,&id,&choice)?;
            }
            Action::ClassifyWritePlan { accepted, genre, mytag, comment } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("写计划只在统一入口里可用".into());}
                classify::write_plan(self,&accepted,huaidj_style_classifier::decision::WriteAcceptance{genre,mytag,comment})?;
            }
            Action::About {} => {
                if !matches!(self.tool,Tool::Toolbox){return Err("「关于」页只在统一入口里显示".into());}
                let exe=std::env::current_exe().map_err(|e|e.to_string())?;
                self.about_info=Some(about::runtime(&exe,&self.state,self.provided_key.is_some())?);
            }
            Action::CheckUpdates {} => {
                if !matches!(self.tool,Tool::Toolbox){return Err("检查更新只在统一入口里使用".into());}
                let checked_at=huaidj_update_core::pipeline::now_rfc3339();
                self.update_status=Some(about::check_updates(about::version(),None,&checked_at));
            }
            // 只读浏览：歌单树与曲目页都从已经读到的快照里取，不碰数据库与音频。
            Action::LibraryBrowse {} => {
                if !matches!(self.tool,Tool::Toolbox){return Err("浏览歌单只在统一入口里可用".into());}
                let tree=library_view::tree(self)?;
                self.browse=Some(json!({"tree":tree,"tracks":Value::Null}));
            }
            Action::LibraryTracks { playlists, offset, limit, sort } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("浏览曲目只在统一入口里可用".into());}
                let limit=limit.unwrap_or(300);
                let sort=sort.unwrap_or_else(||"playlist".to_owned());
                let page=library_view::tracks(self,&playlists,offset,limit,&sort)?;
                let tree=self.browse.as_ref().map(|b|b["tree"].clone()).filter(|t|!t.is_null());
                self.browse=Some(json!({"tree":tree,"tracks":page}));
            }
            // ---- Q41：一套协议的动作面（全部只读，或只改本工具自己的运行数据）----
            Action::ProtocolSelect { source, playlists, tracks } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("选择范围只在统一入口里可用".into());}
                let (playlists,count)=if source=="音乐收藏"||source=="曲库" {
                    // 只读：在已读到的曲库快照里核对歌单还在不在，并按真实数据算总数。
                    let page=library_view::tracks(self,&playlists,0,1,"playlist")?;
                    (playlists,page["total"].as_u64().unwrap_or(0))
                } else {
                    (vec![],tracks.len() as u64)
                };
                let event=self.protocol.select_counted(&source,playlists,tracks,count);
                emit(event);
            }
            Action::ProtocolPlan { capability, scope } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("计划这一步只在统一入口里可用".into());}
                let entry=capability_registry::entries().iter().find(|c|c.id==capability).ok_or("这个功能不在本程序的能力表里")?;
                let (total,evidence)=self.protocol_scope(entry)?;
                let plan=self.protocol.plan(entry.id,scope.as_deref().unwrap_or(entry.scope),total,evidence)?;
                emit(action_protocol::notice_event(&format!("计划已生成：{}，共 {} 首；只读，不会改动任何东西。",plan.name,plan.total)));
            }
            Action::ProtocolReview { plan_token, decisions } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("审阅只在统一入口里可用".into());}
                let event=self.protocol.review(&plan_token,decisions)?;
                emit(event);
            }
            Action::ProtocolApply { plan_token, confirmation_token } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("执行只在统一入口里可用".into());}
                self.protocol_apply(&plan_token,confirmation_token.as_deref(),emit)?;
            }
            Action::ProtocolUndo { undo_id } => {
                if !matches!(self.tool,Tool::Toolbox){return Err("撤销只在统一入口里可用".into());}
                let event=self.protocol.undo(&undo_id)?;
                emit(event);
            }
            Action::Status {} => {
                if self.last.as_ref().is_some_and(|q|q["adapter_task"]=="convert" && q["batch_result"].is_object()) {
                    self.last=Some(conversion_recovery::observe(self,self.last.as_ref().unwrap())?.report);return Ok(self.snapshot());
                }
                if self.last.as_ref().is_some_and(|r|r["adapter_task"]=="filecovers" && r["cover_preparation"].is_null()) {
                    file_cover::check(self)?;return Ok(self.snapshot());
                }
                if self.last.as_ref().is_some_and(|q| q["online_batch"]["online_cover_queue"].is_string() && q.get("outputs").is_none()) {
                    cover_queue::refresh(self, emit)?;
                    *self.active.lock().map_err(|_| "任务状态不可用")? = None;
                    return Ok(self.snapshot());
                }
                let q = self.last.as_ref().ok_or("还没有保存的处理记录")?;
                if q["schema"] == "mixtape.dj-organization.v1" {
                    self.last=Some(curation::observe(self,q)?);
                    return Ok(self.snapshot());
                }
                let session = q["quality_session"]
                    .as_str()
                    .or(q["history_session"].as_str())
                    .or(q["scan_session"].as_str())
                    .or(q["session"].as_str())
                    .ok_or("尚未保存处理记录")?
                    .to_owned();
                let path = Path::new(&session);
                let root = path.parent().ok_or("任务目录不可用")?;
                verify_exports(q)?;
                if let Some(confirmation)=q.get("confirmed_artwork") {
                    let path=Path::new(confirmation["path"].as_str().ok_or("封面确认记录位置缺失")?);
                    huaidj_audio_prepare::validate_owned_output(&self.state,path)?;
                    let pin=huaidj_audio_prepare::ReadOnlyFile::open(path)?;
                    if pin.fact()["sha256"]!=confirmation["sha256"]{return Err("已保存的封面确认记录已变化".into());}
                    let data:Value=serde_json::from_slice(&pin.raw_limit(128*1024)?).map_err(|_|"封面确认记录无法读取")?;
                    let art=huaidj_audio_prepare::ReadOnlyFile::open(Path::new(data["image"]["path"].as_str().ok_or("封面确认记录缺少图片")?))?;
                    if art.fact()["sha256"]!=data["image"]["sha256"]{return Err("已确认的图片内容已变化".into());}
                    art.check()?;pin.check()?;
                }
                let mut result =
                    self.call("status", root, &["--run".into(), session.clone()], emit)?;
                for key in [
                    "outputs",
                    "export_receipt",
                    "export_status",
                    "adapter_task",
                    "adapter_playlist_id",
                    "adapter_playlist_ids",
                    "cover_preparation",
                    "selected_cover",
                    "selected_file_cover",
                    "confirmed_artwork",
                    "local_index",
                    "online_search",
                    "online_batch",
                    "adapter_database_sha256",
                    "inventory",
                    "rekordbox_origin_session",
                ] {
                    if let Some(v) = q.get(key) {
                        result[key] = v.clone();
                    }
                }
                if matches!(q["adapter_task"].as_str(),Some("convert"|"cover"|"filecovers")) && q.get("outputs").is_some() {
                    result["summary_text"]=q["summary_text"].clone();
                }
                self.last = Some(result);
            }
        }
        if self.last.as_ref().is_some_and(|q|q["adapter_task"]=="cover" && q["local_index"].is_object()) {
            cover_queue::checkpoint(self)?;
        }
        *self.active.lock().map_err(|_| "任务状态不可用")? = None;
        Ok(self.snapshot())
    }
    fn call(&self, op: &str, root: &Path, args: &[String], emit: &dyn Fn(Value)) -> Result<Value> {
        *self.active.lock().map_err(|_| "任务状态不可用")? = Some(Active {
            root: root.into(),
            session: None,
        });
        run(
            &self.backend,
            op,
            root,
            args,
            &self.active,
            &self.cancel,
            emit,
        )
    }
}
// A new scope still comes from the saved snapshot used to create it.
// Keep the new membership and readback facts; never label a changed source as saved.
fn retain_saved_library_source(previous: Option<&Value>, next: &mut Value) {
    let Some(previous)=previous.filter(|r|r["saved_library_context"]==true) else {return;};
    for key in ["database_sha256","inventory","inventory_sha256"] {
        let Some(value)=previous[key].as_str().filter(|s|!s.is_empty()) else {return;};
        if next[key]!=value {return;}
    }
    next["saved_library_context"]=json!(true);
    next["saved_snapshot_only"]=json!(true);
    for key in ["automatic_library_restore","live_discovery_error","library_saved_at","source_notice"] {
        if let Some(value)=previous.get(key){next[key]=value.clone();}
    }
    next["summary_text"]=json!("已从保存的曲库快照读取这次歌单范围；未重新读取日常数据库或音乐。切换歌单不会开始扫描或写入。");
}
fn scope(args: &mut Vec<String>, playlist: Option<&str>) {
    if let Some(id) = playlist {
        args.extend(["--playlist-id".into(), id.into()]);
    } else {
        args.extend(["--scope".into(), "all".into()]);
    }
}
fn user_scan_summary(report:&mut Value){
    let result=&report["result"];
    let Some(items)=result["items"].as_array()else{report["summary_text"]=json!("检测记录已保存，请查看完成和未完成项。");return;};
    let measured=items.iter().filter(|r|r["scan"]["status"]=="success" && r["quality"]["decode_status"]=="completed" && r["quality"]["pcm_status"]=="completed").count();
    let held=["cache_review_holds","source_access_holds"].iter().map(|key|result[*key].as_array().map_or(0,Vec::len)).sum::<usize>();
    let incomplete=items.len()+held-measured;
    report["summary_text"]=json!(match result["status"].as_str(){
        Some("cancelled")=>format!("已停止，已检查 {measured} 首；完成的检查记录保留。"),
        Some("completed") if incomplete==0=>format!("已检查 {measured} 首。请查看技术参数和需要核对的项目；音源真实性仍需依据。"),
        _=>format!("已检查 {measured} 首，{incomplete} 首未完成。缺失、不可读或无法解码的音乐保留记录，可查看具体原因。"),
    });
}
fn data_directory(path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(b'C'|b'c')|Prefix::VerbatimDisk(b'C'|b'c')))
        {
            return Err("音乐与处理数据需要保存在数据盘，请更换保存位置。".into());
        }
    }
    huaidj_conversion_outcome::validate_local_path(path)?;
    huaidj_identity_cover::source_index::no_links(path)
}
fn verify_exports(report: &Value) -> Result<()> {
    if report["automatic_cover"].is_object(){return cover_auto::verify(report);}
    if report["conversion_chain"].is_object(){return conversion_recovery::verify_chain(report);}
    let Some(reference) = report.get("export_receipt") else {
        return Ok(());
    };
    let path = Path::new(reference["path"].as_str().ok_or("导出记录的位置缺失")?);
    let pin = huaidj_audio_prepare::ReadOnlyFile::open(path)?;
    if pin.fact()["sha256"] != reference["sha256"] {
        return Err("导出记录已变化，请核实后再继续。".into());
    }
    let document = pin.json()?;
    if document["schema"] != "mixtape.dj-output-export.v1"
        || document["outputs"] != report["outputs"]
    {
        return Err("导出记录与当前任务不一致。".into());
    }
    let root = path.parent().ok_or("导出记录所在位置缺失")?;
    if document["owned_workdir"] != json!(root) {
        return Err("导出记录所属任务已变化。".into());
    }
    for row in document["outputs"].as_array().ok_or("导出音乐列表缺失")? {
        let fact = &row["output"];
        let path = Path::new(fact["path"].as_str().ok_or("导出音乐位置缺失")?);
        huaidj_audio_prepare::validate_owned_output(root, path)?;
        let audio = huaidj_audio_prepare::ReadOnlyFile::open(path)?;
        if audio.fact()["sha256"] != fact["sha256"] {
            return Err("转换好的音乐已移动或内容变化；现有文件保留，请核实记录。".into());
        }
        audio.check()?;
        if let Some(artwork) = row.get("retained_artwork").filter(|a| !a.is_null()) {
            for (file, hash) in [("picture", "picture_sha256"),("link", "link_sha256")] {
                let path = Path::new(artwork[file].as_str().ok_or("副本封面位置缺失")?);
                huaidj_audio_prepare::validate_owned_output(root, path)?;
                let pin = huaidj_audio_prepare::ReadOnlyFile::open(path)?;
                if pin.fact()["sha256"] != artwork[hash] {
                    return Err("副本的封面文件发生变化，已有音乐保留，请核实记录。".into());
                }
                pin.check()?;
            }
        }
    }
    pin.check()
}
/// Export only pinned successful output bytes to one folder a DJ can use.
/// The original source, core output and recovery evidence remain untouched.
fn export_outputs(report: &mut Value, root: &Path, cancel: &AtomicBool) -> Result<()> {
    let run = Path::new(report["run"].as_str().ok_or("转换结果位置尚未保存")?);
    huaidj_audio_prepare::validate_owned_output(root, run)?;
    let pin = huaidj_audio_prepare::ReadOnlyFile::open(&run.join("batch-result.json"))?;
    let result_sha = report["result"]["result_sha256"].as_str().or(report["result_sha256"].as_str()).ok_or("转换结果缺少校验记录")?;
    if pin.fact()["sha256"] != result_sha {
        return Err("转换结果已变化，请核实保存记录".into());
    }
    let batch = pin.json()?;
    let rows = batch["items"].as_array().ok_or("逐曲转换结果尚未取得")?;
    let is_cover = report["adapter_task"] == "cover";
    let directory = root.join(if is_cover { "补全封面的音乐" } else { "转换好的音乐" });
    let mut outputs = vec![];
    let receipt = root.join("output-export.json");
    for row in rows.iter().filter(|r| r["state"] == "success") {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let fact = &row["ready"];
        let source = Path::new(fact["path"].as_str().ok_or("已完成音乐的路径缺失")?);
        huaidj_audio_prepare::validate_owned_output(root, source)?;
        let audio = huaidj_audio_prepare::ReadOnlyFile::open(source)?;
        if audio.fact()["sha256"] != fact["sha256"] {
            return Err("已完成音乐发生变化；现有副本保留，请核实记录".into());
        }
        data_directory(&directory)?;
        fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
        let original = Path::new(row["source"]["path"].as_str().ok_or("原音乐文件名缺失")?);
        let stem = original.file_stem().ok_or("原音乐文件名缺失")?.to_string_lossy();
        let extension = source.extension().ok_or("输出格式缺失")?.to_string_lossy();
        let filename = format!("{stem}.{extension}");
        let destination = directory.join(format!("{:04} {}", outputs.len() + 1, filename));
        audio.intake_copy(&destination)?;
        audio.check()?;
        let copy = huaidj_audio_prepare::ReadOnlyFile::open(&destination)?;
        if copy.fact()["sha256"] != fact["sha256"] {
            return Err("转换结果副本校验失败，尚未标记完成".into());
        }
        let quality = batch["health"]["result"]["items"]
            .as_array()
            .and_then(|items| items.iter().find(|i| i["fact"] == *fact))
            .map(|i| i["quality"].clone())
            .unwrap_or(Value::Null);
        let artwork = huaidj_conversion_core::native::copy_retained_artwork(source, &destination).map_err(|e|e.to_string())?;
        outputs.push(json!({"ordinal":row["ordinal"],"source":row["source"],"core_output":fact,"output":copy.fact(),"quality":quality,"retained_artwork":artwork,"cover_state":row["cover"]["state"],"source_authenticity":"unknown","software_cover_display_verified":false}));
        copy.check()?;
        huaidj_batch_workflow::save(
            &root.join(format!("output-export-{:04}.json",outputs.len())),
            &json!({"schema":"mixtape.dj-output-export.v1","owned_workdir":root,"batch_result":pin.fact(),"outputs":outputs,"source_write":false,"rb_write":false}),
        )?;
    }
    pin.check()?;
    if !outputs.is_empty() {
        huaidj_batch_workflow::save(
            &receipt,
            &json!({"schema":"mixtape.dj-output-export.v1","owned_workdir":root,"batch_result":pin.fact(),"outputs":outputs,"source_write":false,"rb_write":false}),
        )?;
    }
    let exported = outputs.len();
    report["outputs"] = json!(outputs);
    report["export_status"] = json!(if cancel.load(Ordering::SeqCst) {
        "cancelled"
    } else {
        "completed"
    });
    if receipt.is_file() {
        // The persisted representation is authoritative. Reparse it before
        // reporting completion, rather than comparing float estimates held in
        // memory with their independently parsed JSON representation later.
        let receipt_pin=huaidj_audio_prepare::ReadOnlyFile::open(&receipt)?;
        report["outputs"]=receipt_pin.json()?["outputs"].clone();receipt_pin.check()?;
        report["export_receipt"] =
            json!({"path":receipt,"sha256":huaidj_batch_workflow::file_hash(&receipt)?});
    }
    report["summary_text"] = json!(format!(
        "转换成功 {} 首，失败 {} 首；已整理 {} 首到结果文件夹。原文件保留。",
        batch["summary"]["success"].as_u64().unwrap_or(0),
        batch["summary"]["failed"].as_u64().unwrap_or(0),
        exported
    ));
    if is_cover {
        report["summary_text"] = json!(format!("已生成 {} 首带封面的音乐副本，保留原编码；原文件和曲库未修改。软件是否显示封面仍待验证。",exported));
    }
    Ok(())
}
pub fn run(
    exe: &Path,
    op: &str,
    root: &Path,
    args: &[String],
    active: &ActiveJob,
    cancel: &AtomicBool,
    emit: &dyn Fn(Value),
) -> Result<Value> {
    // Test-only A/B switch: `MIXTAPE_STOP_LEGACY=1` reproduces the previous
    // stop path (60 ms poll, marker only through the helper subprocess) so the
    // same harness can report before/after numbers.
    let legacy_stop = std::env::var_os("MIXTAPE_STOP_LEGACY").is_some();
    let mut cmd = Command::new(exe);
    cmd.args(["guided", op, "--workdir", &root.to_string_lossy(), "--json"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let stderr = child.stderr.take().ok_or("进度不可用")?;
    let read_active = active.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stderr)
            .lines()
            .map_while(std::result::Result::ok)
        {
            if let Some(rest) = line.strip_prefix("@session|") {
                if let Some((path, message)) = rest.split_once('|') {
                    let p = PathBuf::from(path);
                    if let Ok(mut state) = read_active.lock() {
                        if let Some(job) = state.as_mut() {
                            if p.starts_with(&job.root) {
                                job.session = Some(p);
                            }
                        }
                    }
                    let _ = tx.send(json!({"phase":"running","message":message}));
                }
            }
            // Real per-item progress from the backend: `@progress|<phase>|<current>|<total>|<label>|<message>`.
            // The numbers come from completed work items, never from a timer.
            if let Some(rest) = line.strip_prefix("@progress|") {
                let mut parts = rest.splitn(5, '|');
                let phase = parts.next().unwrap_or("running");
                let current = parts.next().and_then(|v| v.parse::<u64>().ok());
                let total = parts.next().and_then(|v| v.parse::<u64>().ok());
                let label = parts.next().unwrap_or("");
                let message = parts.next().unwrap_or("");
                if let (Some(current), Some(total)) = (current, total) {
                    let _ = tx.send(json!({
                        "phase":phase,
                        "message":message,
                        "progress":{"phase":phase,"step":label,"current":current,"total":total,"label":label}
                    }));
                }
            }
        }
    });
    let out = child.stdout.take().ok_or("结果不可用")?;
    let read = std::thread::spawn(move || {
        let mut bytes = vec![];
        out.take(64 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
            .map_err(|e| e.to_string())
    });
    let mut cancel_sent = false;
    loop {
        while let Ok(v) = rx.try_recv() {
            emit(v);
        }
        if cancel.load(Ordering::SeqCst) && !cancel_sent && op != "cancel" {
            if let Some(job) = active.lock().map_err(|_| "任务状态不可用")?.clone() {
                if let Some(session) = job.session {
                    let backend = exe.to_owned();
                    cancel_sent = true;
                    emit(json!({"phase":"cancelling","cancelling":true,"message":"正在停下当前一步；已完成的输出会保留。"}));
                    // Fast path for the workflows whose children watch the
                    // session marker: the owner writes the same cooperative
                    // marker the `guided cancel` helper writes, without paying
                    // another process spawn. The helper still runs below as the
                    // authoritative path for every other workflow.
                    let marker = session.join("cancel.json");
                    if !legacy_stop && session.starts_with(&job.root) {
                        let _ = huaidj_batch_workflow::save(
                            &marker,
                            &json!({"cancel_requested":true,"source":"desktop_stop_button"}),
                        );
                    }
                    std::thread::spawn(move || {
                        let state = Arc::new(Mutex::new(None));
                        let _ = run(
                            &backend,
                            "cancel",
                            &job.root,
                            &["--run".into(), session.to_string_lossy().into_owned()],
                            &state,
                            &AtomicBool::new(false),
                            &|_| {},
                        );
                    });
                }
            }
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(if legacy_stop { 60 } else { 20 }));
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let _ = reader.join();
    while let Ok(v) = rx.try_recv() {
        emit(v);
    }
    let bytes = read.join().map_err(|_| "结果读取中断")??;
    if bytes.len() > 64 * 1024 * 1024 {
        return Err("结果太大，请查看已保存的处理记录".into());
    }
    let mut value: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("后台结果待核实：{e}"))?;
    value["adapter_exit_code"] = json!(status.code());
    if !matches!(status.code(), Some(0 | 4 | 5)) {
        return Err(backend_failure(op,&value));
    }
    Ok(value)
}
fn backend_failure(op:&str,value:&Value)->String {
    // Discovery recovery uses the structured reason, not localized prose.
    let fields=if op=="rekordbox" {["error","summary_text"]}else{["summary_text","error"]};
    fields.iter().find_map(|k|value[*k].as_str()).unwrap_or("处理未完成，已有记录保留").to_owned()
}
#[cfg(test)]
#[test]
fn discovery_machine_reason_is_kept_separate_from_the_user_message() {
    let q=json!({"error":"rekordbox_running_current_state_unknown","summary_text":"未执行成功：rekordbox_running_current_state_unknown。请稍后读取。"});
    assert_eq!(backend_failure("rekordbox",&q),"rekordbox_running_current_state_unknown");
    assert_eq!(backend_failure("apply",&q),q["summary_text"].as_str().unwrap());
    assert_eq!(backend_failure("rekordbox",&json!({"summary_text":"missing component"})),"missing component");
}
/// Small UI projection. Full protected metadata and evidence remain in the saved
/// backend report; the UI never equates omitted unknowns with successful checks.
pub fn project_report(value: &Value) -> Value {
    let mut out = value.clone();
    if let Some(scope) = out["worklist_scope"].as_object_mut() {
        if let Some(positions) = scope.remove("positions") {
            scope.insert(
                "position_count".into(),
                json!(positions.as_array().map_or(0, Vec::len)),
            );
        }
    }
    if let Some(map) = out.as_object_mut() {
        for key in [
            "placements",
            "inputs",
            "source_assertions",
            "catalog",
            "historical",
            "current",
            "audit",
            "decisions",
            "prior_review_revisions",
            "attempts",
        ] {
            map.remove(key);
        }
    }
    // 读取路径「一个字都不提」：rekordbox 的后台小助手（rekordboxAgent.exe）在待命
    // 是正常状态，只读安全由内部核验保证。这条事实只进 diagnostics（技术详情），
    // 不进任何用户可见文案（用户 2026-10-14 指令）。
    if out["rekordbox_process_state"] == json!("agent_only") {
        if let Some(map) = out.as_object_mut() {
            let backend_notice = map.remove("source_notice");
            let mut diagnostics = map
                .remove("diagnostics")
                .unwrap_or_else(|| json!({}));
            if let Some(fields) = diagnostics.as_object_mut() {
                fields.insert("rekordbox_agent".into(), json!(
                    "检测到 AlphaTheta 官方的后台助手 rekordboxAgent.exe（Electron 常驻进程，不是主程序）；本次按只读读取，未写入曲库。写入时由工具在你确认后自动停掉它。"
                ));
                if let Some(notice) = backend_notice {
                    fields.insert("backend_notice".into(), notice);
                }
            }
            map.insert("diagnostics".into(), diagnostics);
        }
    }
    for key in ["objects", "existing_objects"] {
        if let Some(rows) = out[key].as_array_mut() {
            for row in rows {
                if let Some(map) = row.as_object_mut() {
                    for field in ["protected", "expected_before", "source_assertions"] {
                        map.remove(field);
                    }
                    if let Some(history) = map.get_mut("history").and_then(Value::as_object_mut) {
                        history.remove("raw_metadata");
                        history.remove("candidates");
                    }
                }
            }
        }
    }
    if let Some(session) = value["session"].as_str() {
        out["saved_report"] = json!(Path::new(session).join("user-report.json"));
    }
    out
}
pub fn contract(tool: Tool) -> Value {
    let mut value = json!({"schema":"mixtape.dj-tool-contract.v1","tool":tool,"title":tool.title(),"tasks":tool.tasks(),"three_independent_executables":true,"global_workbench":matches!(tool,Tool::Toolbox),"design_source":"user 20261012 DOCX/ZIP","service":"existing HuaiDJPrepare guided CLI and pinned Curator CLI","native_window_created":false,"automatic_audio_scan":false,"production_writer":matches!(tool,Tool::Organize),"automatic_database_write":false,"explicit_database_confirmation_required":true,"GUI_UAT":"NOT_RUN"});
    // Additive, unified entry only: the three tool contracts keep the exact
    // fields they already had, so --describe-ui output stays comparable.
    if matches!(tool, Tool::Toolbox) {
        value["unified_entry"] = json!(true);
        value["capability_column"] = capability_column();
        value["capability_column_scope"] = json!("single_window_left_column");
        // Q38：能力清单（新增字段；既有字段名一个都不改）。界面由它生成，不再由页面各自互写。
        // Q41：统一协议（步骤/令牌/事件/状态槽/撤销）也只随统一入口发布。
        // 三个单工具的既有字段名与取值逐字节不变（D4 契约 + Q19/Q24 的逐字节比对口径）。
        value["capabilities"] = capability_registry::contract_value();
        value["action_protocol"] = action_protocol::contract_value();
        value["planned_capabilities"] = json!([]);
        value["planned_state_explained"] = json!(true);
        // Q30：两个新能力的精确口径（写入仍受门控；界面只读核对）。
        value["delivery"] = json!({
            "rbimport": {
                "plan": "read_only_available",
                "row_preview": "read_only_available",
                "rehearsal": "owned_copy_available",
                "write": "policy_off",
                "import_publication_enabled": false,
                "writer_lock": "self_identifying_with_evidence_takeover",
                "write_flow": ["freeze", "backup_with_verified_restore", "1-3_track_pilot", "user_review", "batch"],
                "plan_discovered_by": ["remembered_root", "tool_output_tree", "user_added_source_folders"]
            },
            "classify": {
                "model": "bundled_offline",
                "model_never_uploads_audio": true,
                "taxonomy": "discogs400_official",
                "decision_sources": ["model", "online", "library"],
                "conflict": "user_choice_required",
                "insufficient": "held_or_undecided",
                "online_evidence": "optional_user_approved_metadata_only",
                "online_sources": ["musicbrainz", "discogs", "bandcamp", "beatport"],
                "online_source_status_is_measured": true,
                "notes_mytag_write": "plan_only_no_writer"
            }
        });
        value["window_icon"] = json!({"exe_group":100,"window_group":200,"asset":icons::EXE_ICON,"frames":"16/20/24/32/48/64/128/256","dark_native_titlebar":true});
        // 「关于」页的静态部分（构建指纹、资源版本、更新源现状）。运行期字段
        // （当前 EXE 校验值、日志位置、脱敏诊断）由 `about` 动作给出。
        value["about"] = json!({
            "product": about::PRODUCT,
            "version": about::version(),
            "build": about::build(),
            "resources": about::resources(),
            "updates": about::updates(),
            "runtime_action": "about",
            "runtime_includes": ["exe.sha256","exe.path_display","logs.dir_display","diagnostics"],
            "update_check_action": "check_updates",
            "never_silent_update": true,
            "third_party_entry": "THIRD_PARTY_NOTICES.md / THIRD_PARTY_LICENSES.txt（随发行包提供；缺文件时给白话提示）",
            "noncommercial": "自有代码 GPL-3.0-or-later；发行包内含非商用许可资源，整体仅限非商业用途"
        });
        value["icons"] = icons::contract_block();
        value["capability_owner_dispatch"] = json!("each action runs under its owning tool identity");
        value["intake_windows"] = intake::Window::windows();
        value["intake_default_window"] = json!("today");
        value["intelligent_preparation"] = json!({
            "plan_before_start":true,
            "plan_is_read_only":true,
            "auto_scan_default_off":true,
            "reference_discovery":"ready",
            "reference_discovery_state":intake::source_discovery_card(),
            "source_discovery_action":"intake_discover_folders",
            "drag_and_drop":{"files":true,"folders":true,"native_paths":true},
            "write_gate":"read_only_traffic_light",
            "import_available":false,
            "rollback":"records_and_organization_restore",
            "manual_queue":"failed_items_with_next_step",
            "bill_after_run":true,
            "keyboard":"list_row_enter_expands_details",
            "no_developer_terms_on_screen":true
        });
    }
    value["legal"] = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "license": "GPL-3.0-or-later",
        "copyright": "Copyright (C) 2026 ownlight6; 坏DJ工具箱 contributors, for their respective contributions",
        "terms": include_str!("../../../LICENSE"),
        "notice": include_str!("../../../NOTICE"),
        "third_party": include_str!("../../../THIRD_PARTY_NOTICES.md"),
        "public_release": false
    });
    value
}
fn script_json(value: &Value) -> String {
    value.to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}
pub fn html(tool: Tool) -> String {
    // 统一入口额外带上交付图标包的 payload（`window.HUAIDJ_ICONS`，构建期由
    // build.rs 从 `assets/huaidj-icons-v1` 原字节生成）；三个单工具页面不带它，
    // 它们的脚本路径与版面保持原样。
    // 统一入口额外带上图标 payload 与 rekordbox 式双栗歌单选择器；
    // 三个单工具页面保持原样（它们没有歌单树）。
    let picker = include_str!("../ui/playlist-picker.js");
    let script = if matches!(tool, Tool::Toolbox) {
        format!("{}
{}
{}", icons::PAYLOAD, picker, include_str!("../ui/app.js"))
    } else {
        include_str!("../ui/app.js").to_string()
    };
    include_str!("../ui/index.html")
        .replace("__STYLE__", include_str!("../ui/style.css"))
        .replace("__SCRIPT__", &script)
        .replace("__BOOT__", &script_json(&contract(tool)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionRequest {
    schema: String,
    backend: PathBuf,
    backend_sha256: String,
    state_root: PathBuf,
    actions: Vec<Action>,
}
/// 只读体检的判读（Q41「查健康」）：人话原因 + 下一步，不猜、不判真伪。
fn health_verdict(row: &Value) -> Option<(String,String)> {
    if row["missing"].as_bool()==Some(true) {
        return Some(("这首歌在曲库里已经找不到了".into(),"在 rekordbox 里重新整理一次歌单，或者把这一条从歌单里去掉".into()));
    }
    if row["cover"].as_bool()!=Some(true) {
        return Some(("没有封面，列表里只能看到文字".into(),"用「补封面」找一张；你核对过再写入".into()));
    }
    if row["rating"].as_i64().unwrap_or(0)==0 {
        return Some(("还没有打星".into(),"在列表里点星，或者让「音乐分类」先给建议".into()));
    }
    if row["has_bpm"].as_bool()!=Some(true) {
        return Some(("还没有测速（速度是空的）".into(),"在 rekordbox 里对这首做一次分析，再回来核对".into()));
    }
    None
}
pub fn headless(tool: Tool, path: &Path) -> Result<Value> {
    let pin = huaidj_audio_prepare::ReadOnlyFile::open(path)?;
    let request: ActionRequest =
        serde_json::from_slice(&pin.raw_limit(512 * 1024)?).map_err(|e| e.to_string())?;
    if request.schema != "mixtape.dj-headless-actions.v1" || request.actions.len() > 32 {
        return Err("headless_request_contract".into());
    }
    let backend = huaidj_audio_prepare::ReadOnlyFile::open(&request.backend)?;
    if backend.fact()["sha256"] != request.backend_sha256 {
        return Err("headless_backend_changed".into());
    }
    let mut controller = Controller::new(tool, request.backend, request.state_root)?;
    let mut views = vec![];
    for action in request.actions {
        controller.cancel.store(false, Ordering::SeqCst);
        views.push(controller.perform(action, &|_| {})?);
        backend.check()?;
        pin.check()?;
    }
    Ok(
        json!({"schema":"mixtape.dj-headless-result.v1","tool":tool,"views":views,"native_window_created":false,"production_accepted":false}),
    )
}
pub fn entry(tool: Tool) -> i32 {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() == 3 && args[0] == "--export-ui" && args[2] == "--json" {
        let path = Path::new(&args[1]);
        let result = (|| -> Result<Value> {
            huaidj_conversion_outcome::validate_local_path(path)?;
            huaidj_identity_cover::source_index::no_links(path)?;
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(path)
                .map_err(|e| e.to_string())?;
            use std::io::Write;
            file.write_all(html(tool).as_bytes())
                .map_err(|e| e.to_string())?;
            drop(file);
            Ok(
                json!({"path":path,"sha256":huaidj_batch_workflow::file_hash(path)?,"native_window_created":false}),
            )
        })();
        match result {
            Ok(v) => {
                println!("{v}");
                return 0;
            }
            Err(e) => {
                println!("{}", json!({"error":e,"native_window_created":false}));
                return 3;
            }
        }
    }
    if args == ["--describe-ui", "--json"] {
        println!("{}", contract(tool));
        return 0;
    }
    if args == ["--check-runtime", "--json"] {
        let result = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| {
                startup::Runtime::load(exe.parent().ok_or("runtime missing")?)
                    .and_then(|runtime| runtime.readback(tool))
            });
        match result {
            Ok(v) => { println!("{v}"); return 0; }
            Err(e) => {
                println!("{}", json!({"error":e,"native_window_created":false,"data_created":false,"production_accepted":false}));
                return 3;
            }
        }
    }
    if args.len() == 3 && args[0] == "--run-actions" && args[2] == "--json" {
        match headless(tool, Path::new(&args[1])) {
            Ok(v) => {
                println!("{v}");
                return 0;
            }
            Err(e) => {
                println!(
                    "{}",
                    json!({"error":e,"native_window_created":false,"production_accepted":false})
                );
                return 3;
            }
        }
    }
    if args.first().map(String::as_str) == Some("--cli") {
        return huaidj_prepare_cli::app_cli::run(args[1..].to_vec());
    }
    if !args.is_empty() {
        eprintln!("unsupported_frontend_arguments");
        return 2;
    }
    #[cfg(windows)]
    {
        match native::open(tool) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                3
            }
        }
    }
    #[cfg(not(windows))]
    {
        2
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The left column and the shipped page must stay in the same vocabulary:
    /// every page named by the shell has to exist as a route in ui/app.js.
    fn capability_page_exists(page: &str) -> bool {
        include_str!("../ui/app.js").contains(&format!("'{page}'"))
    }

    #[test]
    fn unified_entry_headless_run_reuses_the_existing_action_contract() {
        let root = std::env::temp_dir().join(format!("huaidj-toolbox-headless-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();
        let backend = root.join("HuaiDJPrepare.exe");
        fs::write(&backend, b"controlled-test-backend, never executed").unwrap();
        let request = root.join("headless-request.json");
        fs::write(&request, serde_json::to_vec(&json!({
            "schema": "mixtape.dj-headless-actions.v1",
            "backend": backend,
            "backend_sha256": huaidj_batch_workflow::hash(b"controlled-test-backend, never executed"),
            "state_root": root.join("state"),
            "actions": [{"action": "list_recent"}]
        })).unwrap()).unwrap();
        let result = headless(Tool::Toolbox, &request).unwrap();
        assert_eq!(result["schema"], "mixtape.dj-headless-result.v1");
        assert_eq!(result["tool"], "toolbox");
        assert_eq!(result["native_window_created"], false);
        assert_eq!(result["production_accepted"], false);
        assert_eq!(result["views"].as_array().unwrap().len(), 1);
        let view = &result["views"][0];
        assert_eq!(view["tool"], "toolbox");
        assert_eq!(view["title"], "坏DJ工具箱");
        // 14 entries: the same 13 pages plus the start-before list page.
        assert_eq!(view["tasks"].as_array().unwrap().len(), 14);
        assert_eq!(view["automatic_database_write"], false);
        assert_eq!(view["explicit_database_confirmation_required"], true);
    }

    #[test]
    fn cold_local_cache_skips_corrupt_unrelated_history_and_keeps_current_selection() {
        let root=std::env::temp_dir().join(format!("local-cache-selection-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let backend=root.join("backend.exe");fs::write(&backend,b"nonexecuted policy fixture").unwrap();
        let current=root.join("current.wav");let added=root.join("added.ape");fs::write(&current,b"type fixture only, not measured audio").unwrap();fs::write(&added,b"type fixture only, not measured audio").unwrap();
        let bad=root.join("最近处理").join("task-untrusted");fs::create_dir_all(&bad).unwrap();fs::write(bad.join("record.json"),b"{corrupt unrelated history").unwrap();
        let mut c=Controller::new(Tool::Prepare,backend,root.clone()).unwrap();c.perform(Action::AddFiles{paths:vec![current.clone(),added.clone()]},&|_|{}).unwrap();
        let files=c.files.clone();let selected=c.selected(&[1]).unwrap();assert_eq!(selected,vec![added]);let old=c.last.clone();let output=c.output.clone();
        assert!(recent::local_quality_cache(&c,&selected).unwrap().is_none(),"invalid unrelated history must fall back to an independent normal selected scan");
        assert_eq!(c.files,files);assert_eq!(c.selected(&[1]).unwrap(),selected);assert_eq!(c.last,old);assert_eq!(c.output,output);assert!(c.library.is_none());assert!(c.reopened_task.is_none());assert!(!root.join("处理记录").exists());
    }
    #[test]
    fn three_tools_embed_exact_license_and_attribution_offline() {
        for tool in [Tool::Prepare, Tool::Organize, Tool::Health] {
            let boot = contract(tool);
            assert_eq!(boot["legal"]["terms"], include_str!("../../../LICENSE"));
            assert_eq!(boot["legal"]["notice"], include_str!("../../../NOTICE"));
            assert_eq!(boot["legal"]["third_party"], include_str!("../../../THIRD_PARTY_NOTICES.md"));
            assert_eq!(boot["legal"]["license"], "GPL-3.0-or-later");
            assert_eq!(boot["legal"]["public_release"], false);
            let page = html(tool);
            let raw = page.split("window.HUAIDJ_BOOT=").nth(1).unwrap().split(";</script>").next().unwrap();
            assert_eq!(serde_json::from_str::<Value>(raw).unwrap(), boot);
            assert!(page.contains("id=\"about-notices\""));
            assert!(!page.contains("__BOOT__"));
        }
    }
    #[test]
    fn embedded_notice_json_cannot_break_out_of_script() {
        let value = json!({"terms": "</script><img src='https://example.invalid/'> & \u{2028}\u{2029}"});
        let escaped = script_json(&value);
        for c in ['<', '>', '&', '\u{2028}', '\u{2029}'] {
            assert!(!escaped.contains(c));
        }
        assert_eq!(serde_json::from_str::<Value>(&escaped).unwrap(), value);
    }
    #[test]
    fn no_global_workbench_and_set_stays_paused() {
        assert_eq!(Tool::Prepare.tasks().len(), 3);
        assert_eq!(Tool::Organize.tasks().len(), 2);
        assert_eq!(Tool::Health.tasks().len(), 3);
        for t in [Tool::Prepare, Tool::Organize, Tool::Health] {
            assert_eq!(contract(t)["production_writer"], matches!(t,Tool::Organize));
            assert_eq!(contract(t)["automatic_database_write"], false);
            assert_eq!(contract(t)["explicit_database_confirmation_required"], true);
            assert_eq!(contract(t)["automatic_audio_scan"], false);
            assert!(!t.tasks().iter().any(|r| r["id"] == "set"));
        }
    }
    #[test]
    fn saved_playlist_source_survives_scope_change_without_copying_old_membership() {
        let prior=json!({"saved_library_context":true,"database_sha256":"database","inventory":"frozen-inventory","inventory_sha256":"inventory-hash","worklist_scope":{"playlist_id":"old","position_count":2}});
        let mut next=json!({"database_sha256":"database","inventory":"frozen-inventory","inventory_sha256":"inventory-hash","worklist_scope":{"playlist_id":"empty","position_count":0},"audio_read_attempts":0,"rb_write":false});
        let scope=next["worklist_scope"].clone();retain_saved_library_source(Some(&prior),&mut next);
        assert_eq!(next["saved_library_context"],true);assert_eq!(next["saved_snapshot_only"],true);
        assert_eq!(next["worklist_scope"],scope);assert_eq!(next["audio_read_attempts"],0);assert_eq!(next["rb_write"],false);
        assert_eq!(prior["worklist_scope"]["playlist_id"],"old");
    }
    #[test]
    fn changed_or_unverified_library_source_cannot_inherit_saved_provenance() {
        let prior=json!({"saved_library_context":true,"database_sha256":"database","inventory":"frozen-inventory","inventory_sha256":"inventory-hash"});
        for key in ["database_sha256","inventory","inventory_sha256"] {
            for changed in [json!("other"),Value::Null] {
                let mut next=prior.clone();next.as_object_mut().unwrap().remove("saved_library_context");next[key]=changed;
                let before=next.clone();retain_saved_library_source(Some(&prior),&mut next);assert_eq!(next,before);
            }
        }
        let mut current=prior.clone();current.as_object_mut().unwrap().remove("saved_library_context");
        let before=current.clone();retain_saved_library_source(Some(&current.clone()),&mut current);assert_eq!(current,before);
    }
    #[test]
    fn front_end_cannot_request_arbitrary_command_or_unknown_fields() {
        assert!(serde_json::from_str::<Action>(r#"{"action":"shell","command":"cmd"}"#).is_err());
        assert!(
            serde_json::from_str::<Action>(r#"{"action":"discover","command":"cmd"}"#).is_err()
        );
        assert!(serde_json::from_str::<Action>(
            r#"{"action":"convert","selected":[0],"preset":"Original"}"#
        )
        .is_ok());
    }
    #[test]
    fn projection_keeps_unknown_and_exclusions_without_mutating_evidence() {
        let raw = json!({"status":"partial","objects":[{"state":"excluded","protected":{"rating":5},"quality":{"source_authenticity":"unknown","quality_score":null},"history":{"excluded":true,"raw_metadata":{"many":"fields"},"candidates":[{}]}}]});
        let view = project_report(&raw);
        assert_eq!(view["objects"][0]["state"], "excluded");
        assert_eq!(
            view["objects"][0]["quality"]["source_authenticity"],
            "unknown"
        );
        assert!(view["objects"][0]["quality"]["quality_score"].is_null());
        assert_eq!(view["objects"][0]["history"]["excluded"], true);
        assert!(view["objects"][0].get("protected").is_none());
        assert_eq!(raw["objects"][0]["protected"]["rating"], 5);
    }

    #[test]
    fn two_successful_outputs_export_together_without_overwriting_a_receipt() {
        let root=std::env::temp_dir().join(format!("huaidj-two-success-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        #[cfg(windows)] assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::create_dir(&root).unwrap();let run=root.join("core");fs::create_dir(&run).unwrap();
        let mut items=vec![];
        for n in 0..2 {
            let source=root.join(format!("source-{n}.wav"));let ready=run.join(format!("ready-{n}.wav"));
            fs::write(&source,format!("controlled source {n}")).unwrap();fs::write(&ready,format!("controlled output {n}")).unwrap();
            let source=huaidj_audio_prepare::ReadOnlyFile::open(&source).unwrap().fact();let ready=huaidj_audio_prepare::ReadOnlyFile::open(&ready).unwrap().fact();
            items.push(json!({"ordinal":n,"state":"success","source":source,"ready":ready,"cover":{"state":"missing_embedded"}}));
        }
        let batch=json!({"items":items,"summary":{"success":2,"failed":0},"health":{"result":{"items":[]}}});
        let path=run.join("batch-result.json");huaidj_batch_workflow::save(&path,&batch).unwrap();
        let mut report=json!({"run":run,"result_sha256":huaidj_batch_workflow::file_hash(&path).unwrap(),"adapter_task":"convert"});
        export_outputs(&mut report,&root,&AtomicBool::new(false)).unwrap();
        assert_eq!(report["outputs"].as_array().unwrap().len(),2);
        let receipt=huaidj_audio_prepare::ReadOnlyFile::open(&root.join("output-export.json")).unwrap().json().unwrap();
        assert_eq!(receipt["outputs"],report["outputs"]);
        for output in report["outputs"].as_array().unwrap(){assert_eq!(huaidj_batch_workflow::file_hash(Path::new(output["output"]["path"].as_str().unwrap())).unwrap(),output["core_output"]["sha256"]);}
        assert_eq!(huaidj_audio_prepare::ReadOnlyFile::open(&root.join("output-export-0001.json")).unwrap().json().unwrap()["outputs"].as_array().unwrap().len(),1);
        assert_eq!(huaidj_audio_prepare::ReadOnlyFile::open(&root.join("output-export-0002.json")).unwrap().json().unwrap()["outputs"].as_array().unwrap().len(),2);
    }

    #[test]
    fn new_preparation_releases_retry_scope_without_writing_or_dropping_files() {
        let root=std::env::temp_dir().join(format!("huaidj-new-preparation-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        #[cfg(windows)] assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        let mut c=Controller::new(Tool::Prepare,root.join("not-executed.exe"),root.clone()).unwrap();
        let source=root.join("source.wav");let output=root.join("completed.wav");let saved=root.join("saved-retry.json");
        for p in [&source,&output,&saved]{fs::write(p,p.file_name().unwrap().to_string_lossy().as_bytes()).unwrap();}
        let before=[&source,&output,&saved].map(|p|huaidj_batch_workflow::file_hash(p).unwrap());
        c.files=vec![source.clone()];c.last=Some(json!({"adapter_task":"convert","conversion_retryable":true,"status":"failed"}));c.reopened_task=Some("saved-retry".into());c.image_preview=Some(json!({"old":"image"}));c.library=Some(json!({"scope":"unchanged"}));
        let view=c.perform(Action::NewPreparation{},&|_|panic!("must not start processing")).unwrap();
        assert!(view["report"].is_null()&&view["reopened_task"].is_null()&&view["image_preview"].is_null());
        assert_eq!(c.files,vec![source.clone()]);assert_eq!(c.library,Some(json!({"scope":"unchanged"})));
        assert_eq!(before,[&source,&output,&saved].map(|p|huaidj_batch_workflow::file_hash(p).unwrap()));
        assert_eq!(fs::read_dir(&root).unwrap().count(),3);
    }


    #[test]
    fn unified_entry_runs_each_action_under_the_tool_that_already_owns_it() {
        assert_eq!(Action::Convert { selected: vec![0], preset: "Original".into(), sample_rate: None, device: None }.owner(), Tool::Prepare);
        assert_eq!(Action::ScanFiles { selected: vec![0] }.owner(), Tool::Prepare);
        assert_eq!(Action::ScanLibrary { playlist: None, fresh: false }.owner(), Tool::Health);
        assert_eq!(Action::AnalyzeOrganization { playlist: None }.owner(), Tool::Organize);
        assert_eq!(Action::ApplyOrganization { confirmation_sha256: "x".into() }.owner(), Tool::Organize);
        for shared in [Action::ListRecent {}, Action::OpenRecent { id: "x".into() }, Action::Discover {}, Action::Cover { playlist: None }, Action::Quality { playlist: None }, Action::Status {}] {
            // Shared workflows stay with audio preparation, whose gates accept them.
            assert_eq!(shared.owner(), Tool::Prepare);
        }
        // The three independent tools never re-dispatch: their own identity wins.
        let root = std::env::temp_dir().join(format!("huaidj-toolbox-owner-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let mut c = Controller::new(Tool::Health, root.join("not-executed.exe"), root.clone()).unwrap();
        let err = c.perform(Action::Convert { selected: vec![0], preset: "Original".into(), sample_rate: None, device: None }, &|_| panic!("must not process")).unwrap_err();
        assert_eq!(err, "转换仅在音频准备工具执行");
        assert!(matches!(c.tool, Tool::Health));
    }

    #[test]
    fn unified_entry_lists_every_capability_and_explains_the_unfinished_ones() {
        let column = capability_column();
        let groups = column["groups"].as_array().unwrap();
        let labels = groups.iter().map(|g| g["label"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(labels, vec!["音频准备", "曲库整理", "曲库体检", "入库与分类"]);
        assert_eq!(column["bottom"].as_array().unwrap().iter().map(|b| b["label"].as_str().unwrap()).collect::<Vec<_>>(), vec!["记录", "设置"]);
        for group in groups {
            for item in group["items"].as_array().unwrap() {
                assert!(capability_page_exists(item["page"].as_str().unwrap()), "left column page must exist in the UI: {}", item["page"]);
            }
            assert!(capability_page_exists(group["page"].as_str().unwrap()));
        }
        // Q30：两个入口接线后，左栏不再有「还没做好」的条目；
        // 仍在门控里的子步骤由页面内的白话说明承担。
        assert!(column["planned"].as_array().unwrap().is_empty());
        assert!(!column.to_string().contains("还没做好"));
        // Q42：deliver 组只保留「入库 rekordbox」；「音乐分类」唯一入口在「曲库整理」组。
        // 按 id/页面查，不按下标或名字硬编码（以后改分组不会再崩）。
        let items_of = |group_id: &str| -> Vec<Value> {
            groups.iter()
                .find(|g| g["id"] == json!(group_id))
                .and_then(|g| g["items"].as_array().cloned())
                .unwrap_or_default()
        };
        let deliver = items_of("deliver");
        assert_eq!(deliver.len(), 1, "入库与分类组只应剩「入库 rekordbox」：{deliver:?}");
        assert_eq!(deliver[0]["page"], json!("rbimport"));
        assert!(deliver[0]["hint"].as_str().unwrap().chars().count() > 8);
        let organize = items_of("organize");
        // 合并后的「音乐分类」在界面层只有一条：契约里 organize 组保留两个旧页面，
        // app.js 把这两条合并成唯一入口（label 只写一次）。
        assert_eq!(organize.iter().filter(|i| i["page"] == json!("classify")).count(), 0, "分类页不再单独挂左栏条目");
        assert!(organize.iter().any(|i| i["page"] == json!("organize")));
        let ui = include_str!("../ui/app.js");
        assert!(ui.contains("group.id==='organize'"), "界面层必须保留「音乐分类」唯一合并入口");
        assert_eq!(ui.matches("label:'音乐分类'").count(), 1, "界面层只允许一处合并入口定义");
        let classify = capability_registry::entries().iter().find(|c| c.id == "classify").unwrap();
        assert!(classify.legacy_pages.contains(&"classify"), "分类页仍由 classify 能力带出");
        assert!(classify.legacy_pages.contains(&"organize") && classify.legacy_pages.contains(&"ratings"));
        // Q42：同一能力/同一个名字在左栏只能出现一次（用户抱怨过「两个一模一样的入口」）。
        let mut labels: Vec<String> = vec![];
        for group in groups {
            labels.push(group["label"].as_str().unwrap().to_string());
            for item in group["items"].as_array().unwrap() {
                labels.push(item["label"].as_str().unwrap().to_string());
            }
        }
        for bottom in column["bottom"].as_array().unwrap() {
            labels.push(bottom["label"].as_str().unwrap().to_string());
        }
        let mut seen = std::collections::BTreeSet::new();
        for label in &labels {
            assert!(seen.insert(label.clone()), "左栏出现重复入口：{label}");
        }
        // No developer term reaches the left column or the unfinished states.
        let text = column.to_string();
        for banned in ["PCM", "RMS", "dBFS", "LUFS", "SHA", "JSON", "sha256", "JSON.stringify", "ambiguous", "snake"] {
            assert!(!text.contains(banned), "developer term in the capability column: {banned}");
        }
        let tasks = Tool::Toolbox.tasks();
        assert_eq!(tasks[0]["id"], "audio");
        assert!(tasks.iter().all(|t| capability_page_exists(t["id"].as_str().unwrap())));
        for tool in [Tool::Prepare, Tool::Organize, Tool::Health] {
            assert!(!tool.tasks().iter().any(|t| matches!(t["id"].as_str(), Some("audio" | "library" | "inspect" | "rbimport" | "classify"))));
            assert!(contract(tool).get("capabilities").is_none() && contract(tool).get("capability_column").is_none());
            assert_eq!(contract(tool)["global_workbench"], false);
            assert!(contract(tool)["tasks"].as_array().unwrap().len() <= 3);
        }
        let shell = contract(Tool::Toolbox);
        assert_eq!(shell["unified_entry"], true);
        assert_eq!(shell["global_workbench"], true);
        assert_eq!(shell["planned_capabilities"], json!([]));
        assert_eq!(shell["delivery"]["rbimport"]["write"], "policy_off");
        assert_eq!(shell["delivery"]["rbimport"]["import_publication_enabled"], false);
        assert_eq!(shell["delivery"]["classify"]["decision_sources"], json!(["model", "online", "library"]));
        assert_eq!(shell["delivery"]["classify"]["notes_mytag_write"], "plan_only_no_writer");
        assert_eq!(shell["three_independent_executables"], true);
        assert_eq!(shell["explicit_database_confirmation_required"], true);
        assert_eq!(shell["automatic_audio_scan"], false);
        assert_eq!(shell["tool"], "toolbox");
        assert_eq!(shell["native_window_created"], false);
        assert!(shell["legal"]["terms"].as_str().unwrap().len() > 1000);
    }

#[test]
    fn unified_entry_announces_the_intelligent_preparation_rules_additively() {
        let shell = contract(Tool::Toolbox);
        assert_eq!(shell["intake_default_window"], "today");
        assert_eq!(shell["intake_windows"].as_array().unwrap().len(), 4);
        let preparation = &shell["intelligent_preparation"];
        assert_eq!(preparation["plan_before_start"], true);
        assert_eq!(preparation["plan_is_read_only"], true);
        assert_eq!(preparation["auto_scan_default_off"], true);
        assert_eq!(preparation["import_available"], false);
        assert_eq!(preparation["no_developer_terms_on_screen"], true);
        assert_eq!(preparation["write_gate"], "read_only_traffic_light");
        assert_eq!(preparation["drag_and_drop"]["files"], true);
        assert_eq!(preparation["drag_and_drop"]["folders"], true);
        assert_eq!(preparation["rollback"], "records_and_organization_restore");
        assert_eq!(preparation["reference_discovery"], "ready");
        assert_eq!(preparation["source_discovery_action"], "intake_discover_folders");
        let discovery = &preparation["reference_discovery_state"];
        assert_eq!(discovery["state"], "ready");
        assert!(!discovery.to_string().contains("还没做好"));
        assert!(discovery["note"].as_str().unwrap().contains("只读"));
        assert!(discovery["boundary"].as_str().unwrap().contains("不扫全盘"));
        assert!(discovery["boundary"].as_str().unwrap().contains("预先勾选"));
        assert_eq!(discovery["action"]["kind"], "discover_folders");
        assert!(discovery["action"]["label"].as_str().unwrap().chars().count() > 3);
        for banned in ["PCM", "RMS", "dBFS", "LUFS", "SHA", "JSON", "sha256"] {
            assert!(!preparation.to_string().contains(banned), "{banned}");
        }
        // 三个原工具的契约里完全没有这些新字段：既有 CLI 逐字节不变。
        for tool in [Tool::Prepare, Tool::Organize, Tool::Health] {
            let original = contract(tool);
            assert!(original.get("intake_windows").is_none());
            assert!(original.get("intake_default_window").is_none());
            assert!(original.get("intelligent_preparation").is_none());
        }
        assert!(capability_page_exists("plan"));
        assert_eq!(Tool::Toolbox.tasks()[0]["id"], "audio");
        assert_eq!(Tool::Toolbox.tasks()[1]["id"], "plan");
        let prepare_group = capability_column()["groups"][0].clone();
        assert_eq!(prepare_group["items"][0]["page"], "plan");
    }

    #[test]
    fn the_intelligent_preparation_actions_belong_to_the_unified_entry_only() {
        let actions = [
            Action::Plan {},
            Action::IntakeScan { window: "today".into(), days: None },
            Action::IntakeLoad { window: "last3".into(), days: None },
            Action::IntakeAutoLoad { enabled: true },
            Action::IntakeRemoveFolder { index: 0 },
            Action::IntakeDiscoverFolders {},
            Action::IntakeAddDiscoveredFolders { ids: vec!["windows_shell.download_dir.known_folder".into()] },
        ];
        for action in &actions {
            assert_eq!(action.owner(), Tool::Toolbox);
        }
        for tool in [Tool::Prepare, Tool::Organize, Tool::Health] {
            let root = std::env::temp_dir().join(format!(
                "huaidj-shell-actions-{tool:?}-{}-{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
            ));
            let mut c = Controller::new(tool, root.join("not-executed.exe"), root).unwrap();
            for action in [
                Action::Plan {},
                Action::IntakeScan { window: "today".into(), days: None },
                Action::IntakeAutoLoad { enabled: true },
            ] {
                assert!(c.perform(action, &|_| panic!("must not process")).is_err());
            }
        }
    }

    #[test]
    fn headless_plan_lists_the_queue_before_anything_starts() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-headless-plan-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let backend = root.join("HuaiDJPrepare.exe");
        fs::write(&backend, b"controlled-test-backend, never executed").unwrap();
        let source = root.join("待处理.wav");
        fs::write(&source, b"type fixture only, not measured audio").unwrap();
        let request = root.join("headless-request.json");
        fs::write(
            &request,
            serde_json::to_vec(&json!({
                "schema": "mixtape.dj-headless-actions.v1",
                "backend": backend,
                "backend_sha256": huaidj_batch_workflow::hash(b"controlled-test-backend, never executed"),
                "state_root": root.join("state"),
                "actions": [
                    {"action": "add_files", "paths": [source]},
                    {"action": "plan"}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let result = headless(Tool::Toolbox, &request).unwrap();
        let view = &result["views"][1];
        assert_eq!(view["intake"]["plan"]["schema"], "mixtape.dj-intake-plan.v1");
        assert_eq!(view["intake"]["plan"]["counts"]["total"], 1);
        assert_eq!(view["intake"]["plan"]["write_gate"]["write_access"], false);
        assert_eq!(view["intake"]["settings"]["default_window"], "today");
        assert_eq!(view["intake"]["settings"]["auto_load_today"], false);
        // 加文件不会写任何记录：状态目录里只有设置项可能的文件。
        assert!(!root.join("state").join("最近处理").exists());
    }

    #[test]
    fn headless_discovers_download_folders_without_preselection() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-headless-discovery-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let backend = root.join("HuaiDJPrepare.exe");
        fs::write(&backend, b"controlled-test-backend, never executed").unwrap();
        let request = root.join("headless-request.json");
        fs::write(
            &request,
            serde_json::to_vec(&json!({
                "schema": "mixtape.dj-headless-actions.v1",
                "backend": backend,
                "backend_sha256": huaidj_batch_workflow::hash(b"controlled-test-backend, never executed"),
                "state_root": root.join("state"),
                "actions": [
                    {"action": "intake_discover_folders"}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let result = headless(Tool::Toolbox, &request).unwrap();
        let view = &result["views"][0];
        // 能力卡已经换成真动作，不再说自己「还没做好」。
        let card = &view["intake"]["settings"]["source_discovery"];
        assert_eq!(card["state"], "ready");
        assert_eq!(card["action"]["kind"], "discover_folders");
        // 发现结果：多个来源并列、谁都不预选（id 由界面显式回传才生效）。
        let discovery = &view["intake"]["discovery"];
        assert_eq!(discovery["schema"], "mixtape.dj-folder-discovery.v1");
        assert_eq!(discovery["preselection"], "none");
        assert!(discovery["found"].is_array());
        assert_eq!(
            discovery["found_count"].as_u64().unwrap(),
            discovery["found"].as_array().unwrap().len() as u64
        );
        for row in discovery["found"].as_array().unwrap() {
            assert!(row.get("selected").is_none(), "发现结果不得带预选标记：{row}");
        }
        // 不勾选就加入：明确的报错，不是默默写入。
        let request2 = root.join("headless-request-2.json");
        fs::write(
            &request2,
            serde_json::to_vec(&json!({
                "schema": "mixtape.dj-headless-actions.v1",
                "backend": root.join("HuaiDJPrepare.exe"),
                "backend_sha256": huaidj_batch_workflow::hash(b"controlled-test-backend, never executed"),
                "state_root": root.join("state"),
                "actions": [
                    {"action": "intake_add_discovered_folders", "ids": []}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let error = headless(Tool::Toolbox, &request2).unwrap_err();
        assert!(error.contains("请先勾选"), "{error}");
        assert!(!root.join("state").join("来源目录.json").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_read_path_says_nothing_about_the_rekordbox_agent() {
        let raw = json!({
            "adapter_task":"library",
            "rekordbox_process_state":"agent_only",
            "source_notice":"检测到 rekordbox 后台服务（rekordboxAgent.exe）在运行：已按只读方式读取曲库，未写入任何内容。如果你刚在 rekordbox 里改过歌单，请完全退出 rekordbox 后重新读取。",
            "summary_text":"共 10 首音乐、3 个歌单。",
            "steps":["选择歌单","确认这次的整理范围"]
        });
        let shown = project_report(&raw);
        assert!(shown.get("source_notice").is_none(), "{shown}");
        // 用户可见字段（标题/摘要/步骤/行）逐个扫禁词：一个字都不许提前台小助手。
        let banned = [
            "rekordboxAgent",
            "后台服务",
            "后台小助手",
            "完全退出",
            "重新读取",
            "被别的程序占着",
            "任务管理器",
        ];
        let mut visible = vec![
            shown["summary_text"].clone(),
            shown["adapter_task"].clone(),
            shown["steps"].clone(),
        ];
        for row in shown["items"].as_array().into_iter().flatten() {
            visible.push(row.clone());
        }
        for field in visible {
            let text = field.to_string();
            for word in banned {
                assert!(!text.contains(word), "{word} 出现在用户可见字段：{text}");
            }
        }
        // 技术详情（diagnostics）：准确事实必须保留，且不许写成模糊的「被别的程序占着」。
        let text = shown["diagnostics"]["rekordbox_agent"].as_str().unwrap();
        assert!(text.contains("AlphaTheta 官方的后台助手"), "{text}");
        assert!(text.contains("rekordboxAgent.exe"), "{text}");
        assert!(text.contains("不是主程序"), "{text}");
        assert!(text.contains("按只读读取"), "{text}");
        assert!(text.contains("未写入曲库"), "{text}");
        assert!(shown["diagnostics"]["backend_notice"]
            .as_str()
            .unwrap()
            .contains("rekordboxAgent.exe"));
        // 主程序真的在跑（不是 agent）时，原来的提示照旧，不静默。
        let main_app = json!({"rekordbox_process_state":"main_app_running","source_notice":"rekordbox 正在使用曲库。"});
        assert_eq!(project_report(&main_app)["source_notice"], "rekordbox 正在使用曲库。");
    }

    #[test]
    fn the_download_folder_card_is_a_real_action_in_the_ui() {
        let ui = include_str!("../ui/app.js");
        assert!(ui.contains("intake_discover_folders"));
        assert!(ui.contains("intake_add_discovered_folders"));
        assert!(ui.contains("discoveryChecked"));
        assert!(!ui.contains("discovery.badge??'还没做好'"));
        // 「还没做好」的新卡片只可能来自未完成的卡片分支，不再是发现卡片的默认值。
        let card = intake::source_discovery_card();
        assert_eq!(card["state"], "ready");
        assert!(card.get("badge").is_none());
    }

    #[test]
    fn headless_refuses_an_unknown_time_window_without_scanning() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-headless-window-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let backend = root.join("HuaiDJPrepare.exe");
        fs::write(&backend, b"controlled-test-backend, never executed").unwrap();
        let request = root.join("headless-request.json");
        fs::write(
            &request,
            serde_json::to_vec(&json!({
                "schema": "mixtape.dj-headless-actions.v1",
                "backend": backend,
                "backend_sha256": huaidj_batch_workflow::hash(b"controlled-test-backend, never executed"),
                "state_root": root.join("state"),
                "actions": [{"action": "intake_scan", "window": "C:\\\\Windows"}]
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            headless(Tool::Toolbox, &request).unwrap_err(),
            "时间范围选择已变化，请重新选择"
        );
    }

    #[test]
    fn new_preparation_is_rejected_by_other_independent_tools() {
        for tool in [Tool::Organize,Tool::Health]{
            let root=std::env::temp_dir().join(format!("huaidj-new-preparation-reject-{:?}-{}-{}",tool,std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
            let mut c=Controller::new(tool,root.join("not-executed.exe"),root).unwrap();let prior=json!({"status":"existing"});c.last=Some(prior.clone());
            assert!(c.perform(Action::NewPreparation{},&|_|panic!("must not process")).is_err());assert_eq!(c.last,Some(prior));
        }
    }

    // ---------------------------------------------------------------- E4 图标与关于页
    /// 交付图标包：payload 的每个 data URI 解回来必须与仓库里的交付 PNG 逐位一致
    /// （不手抄哈希；任何重绘、重压缩或换图都会在这里露出来）。
    #[test]
    fn icon_payload_is_the_delivered_package_byte_for_byte() {
        let payload = icons::PAYLOAD;
        assert!(payload.starts_with("window.HUAIDJ_ICONS="), "payload must be the generated script line");
        let json_text = payload
            .trim_start_matches("window.HUAIDJ_ICONS=")
            .trim_end_matches('\n')
            .trim_end_matches(';');
        let value: Value = serde_json::from_str(json_text).unwrap();
        assert_eq!(value["schema"], "mixtape.dj-icons-payload.v1");
        assert_eq!(value["icons"].as_u64().unwrap(), 70);
        assert_eq!(value["package_version"], icons::PACKAGE_VERSION);
        let manifest: Value = serde_json::from_str(icons::MANIFEST).unwrap();
        let rows = manifest["files"].as_array().unwrap();
        assert_eq!(rows.len(), 70 * 3 * 3, "70 icons × three colorways × three tiers");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/huaidj-icons-v1");
        for row in rows {
            let id = row["id"].as_str().unwrap();
            let colorway = row["colorway"].as_str().unwrap();
            let tier = row["tier"].as_u64().unwrap();
            let relative = row["file"].as_str().unwrap();
            let bytes = fs::read(root.join(relative)).unwrap_or_else(|e| panic!("icon asset missing: {relative} ({e})"));
            assert_eq!(huaidj_update_core::sha256::hash_bytes(&bytes), row["sha256"].as_str().unwrap(), "delivered bytes changed: {relative}");
            assert_eq!(bytes.len() as u64, row["bytes"].as_u64().unwrap());
            let uri = value["png"][colorway][tier.to_string()][id].as_str().unwrap();
            assert!(uri.starts_with("data:image/png;base64,"), "{colorway}/{tier}/{id} is not a PNG data URI");
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(uri.trim_start_matches("data:image/png;base64,"))
                .unwrap();
            assert_eq!(decoded, bytes, "payload differs from the delivered PNG: {colorway}/{tier}/{id}");
        }
        // 品牌位：交付 SVG 原字节（标记 + 转曲字标），同样逐位核对。
        let brand = manifest["brand"].as_array().unwrap();
        assert_eq!(brand.len(), 2);
        assert!(brand.iter().any(|row| row["file"] == icons::BRAND_LOCKUP && row["file"].as_str().unwrap().ends_with("_outlined.svg")), "关于页字标必须用转曲版本");
        for row in brand {
            let kind = row["kind"].as_str().unwrap();
            let relative = row["file"].as_str().unwrap();
            let bytes = fs::read(root.join(relative)).unwrap_or_else(|e| panic!("brand asset missing: {relative} ({e})"));
            assert_eq!(huaidj_update_core::sha256::hash_bytes(&bytes), row["sha256"].as_str().unwrap());
            let uri = value["brand"][kind].as_str().unwrap();
            assert!(uri.starts_with("data:image/svg+xml;base64,"), "brand asset must ship as an SVG data URI");
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(uri.trim_start_matches("data:image/svg+xml;base64,"))
                .unwrap();
            assert_eq!(decoded, bytes, "brand payload differs from the delivered SVG: {relative}");
        }
    }

    /// 每个槽位只用交付包里存在的 id、档位与配色；左能力栏一项不落。
    #[test]
    fn icon_slots_cover_the_left_column_and_only_use_delivered_files() {
        let manifest: Value = serde_json::from_str(icons::MANIFEST).unwrap();
        let rows = manifest["files"].as_array().unwrap();
        let delivered = |id: &str, colorway: &str, tier: u32| rows.iter().any(|row| {
            row["id"] == id && row["colorway"] == colorway && row["tier"].as_u64() == Some(u64::from(tier))
        });
        let mut seen = std::collections::BTreeSet::new();
        assert!(icons::SLOTS.len() >= 40, "the unified entry wires a slot per capability and per major button");
        for entry in icons::SLOTS {
            assert!(seen.insert(entry.slot), "duplicate icon slot: {}", entry.slot);
            assert!(icons::ICON_IDS.contains(&entry.icon), "slot {} uses an icon outside the delivered 70: {}", entry.slot, entry.icon);
            assert!(icons::TIERS.contains(&entry.tier), "slot {} uses a tier outside 16/20/24", entry.slot);
            assert!(icons::COLORWAYS.contains(&entry.colorway), "slot {} uses an unknown colorway", entry.slot);
            assert!(delivered(entry.icon, entry.colorway, entry.tier), "slot {} points at a missing delivered file", entry.slot);
            assert!(icons::asset_path(entry.icon, entry.colorway, entry.tier).starts_with("interface/png/"));
        }
        let column = capability_column();
        for group in column["groups"].as_array().unwrap() {
            assert!(seen.contains(format!("cap.group.{}", group["id"].as_str().unwrap()).as_str()), "left column group without an icon slot: {}", group["id"]);
            for item in group["items"].as_array().unwrap() {
                assert!(seen.contains(format!("cap.item.{}", item["page"].as_str().unwrap()).as_str()), "left column item without an icon slot: {}", item["page"]);
            }
        }
        for planned in column["planned"].as_array().unwrap() {
            assert!(seen.contains(format!("cap.planned.{}", planned["id"].as_str().unwrap()).as_str()), "planned entry without an icon slot: {}", planned["id"]);
        }
        assert!(seen.contains("bottom.records") && seen.contains("bottom.settings"));
        // 好按钮的图标用的就是交付配色：绿只在暗底，暖色主动作用深色版本。
        assert_eq!(icons::SLOTS.iter().find(|entry| entry.slot == "button.overview.start").unwrap().colorway, "normal-light");
        assert_eq!(icons::SLOTS.iter().find(|entry| entry.slot == "cap.item.convert").unwrap().colorway, "normal-dark");
        assert_eq!(icons::ACTIVE_COLORWAY, "selected");
    }

    /// 图标 payload 只随统一入口发货；三个单工具页面的脚本与之前完全一致。
    #[test]
    fn the_icon_payload_ships_only_with_the_unified_entry() {
        // 三个单工具的页面脚本本身会引用 window.HUAIDJ_ICONS（有就升级、没有就退回线稿），
        // 但那段「交付图标包的 payload」只随统一入口发货。
        assert!(html(Tool::Toolbox).contains("window.HUAIDJ_ICONS={"));
        assert!(html(Tool::Toolbox).contains("mixtape.dj-icons-payload.v1"));
        for tool in [Tool::Prepare, Tool::Organize, Tool::Health] {
            assert!(!html(tool).contains("mixtape.dj-icons-payload.v1"), "{tool:?} must keep its original page weight");
        }
    }

    /// 「关于」的静态字段只加在统一入口的契约上，三个原工具的契约一个字段都不多。
    #[test]
    fn about_and_icons_are_added_to_the_unified_entry_only() {
        let shell = contract(Tool::Toolbox);
        assert_eq!(shell["icons"]["schema"], "mixtape.dj-icons.v1");
        assert_eq!(shell["icons"]["icons"], 70);
        assert_eq!(shell["icons"]["embedded"], 630);
        assert_eq!(shell["icons"]["payload"], "window.HUAIDJ_ICONS");
        assert_eq!(shell["icons"]["payload_sha256"].as_str().unwrap().len(), 64);
        assert!(shell["icons"]["slots"].as_array().unwrap().len() >= 40);
        let about = &shell["about"];
        assert_eq!(about["product"], "坏DJ工具箱");
        assert_eq!(about["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(about["never_silent_update"], true);
        assert_eq!(about["updates"]["auto_check"], false, "绝不提供自动检查/自动下载");
        assert_eq!(about["updates"]["network"], false);
        assert!(about["build"]["git_short"].as_str().unwrap().len() >= 6);
        assert!(about["build"]["built_at"].as_str().unwrap().ends_with('Z'));
        assert!(about["resources"]["style_model"].as_str().unwrap().contains("larger_clap_music"));
        assert!(about["resources"]["style_labels"].as_str().unwrap().contains("Discogs-400"));
        assert!(about["resources"]["scanner"].as_str().unwrap().contains("0.3.5-formats.2"));
        assert!(about["noncommercial"].as_str().unwrap().contains("非商业用途"));
        assert_eq!(shell["window_icon"]["asset"], "assets/huaidj-icons-v1/brand/toolbox/toolbox.ico");
        for tool in [Tool::Prepare, Tool::Organize, Tool::Health] {
            let original = contract(tool);
            assert!(original.get("about").is_none(), "{tool:?} must not grow an about block");
            assert!(original.get("icons").is_none(), "{tool:?} must not grow an icons block");
        }
    }

    /// 资源版本是从各自 crate 里投出来的事实；本 crate 不手写第二份。
    #[test]
    fn resource_versions_are_projected_from_their_own_crates() {
        let classifier = include_str!("../../../crates/style-classifier/src/lib.rs");
        assert!(classifier.contains("const REVISION"));
        assert!(classifier.contains("a0b4534a"));
        assert!(about::MODEL_REVISION.starts_with("laion/larger_clap_music@a0b4534a"));
        let prepare = include_str!("../../../crates/audio-prepare/src/lib.rs");
        assert!(prepare.contains("0.3.5-formats.2"));
        assert_eq!(about::SCANNER_VERSION, "0.3.5-formats.2");
        assert_eq!(about::resources()["style_labels"], huaidj_style_classifier::taxonomy::TAXONOMY_NAME);
        // 版本号唯一来源必须能进 semver 子集解析（检查更新把它当 current）。
        assert!(huaidj_update_core::version::Version::parse(env!("CARGO_PKG_VERSION")).is_ok());
    }

    /// 关于/检查更新只属于统一入口：三个单工具直接拒绝，且不产生任何处理。
    #[test]
    fn about_and_update_actions_belong_to_the_unified_entry_only() {
        assert_eq!(Action::About {}.owner(), Tool::Toolbox);
        assert_eq!(Action::CheckUpdates {}.owner(), Tool::Toolbox);
        for tool in [Tool::Prepare, Tool::Organize, Tool::Health] {
            let root = std::env::temp_dir().join(format!(
                "huaidj-about-actions-{tool:?}-{}-{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
            ));
            let mut c = Controller::new(tool, root.join("not-executed.exe"), root).unwrap();
            assert!(c.perform(Action::About {}, &|_| panic!("must not process")).is_err());
            assert!(c.perform(Action::CheckUpdates {}, &|_| panic!("must not process")).is_err());
        }
    }

    /// 未配置更新源：白话说明 + 不报错 + 不发网络请求。
    #[test]
    fn check_updates_explains_an_unconfigured_source_without_an_error() {
        let value = about::check_updates_with(env!("CARGO_PKG_VERSION"), None, None, "2026-10-14T12:00:00Z");
        assert_eq!(value["status"], "not_configured");
        assert_eq!(value["exit_code"], 2);
        let message = value["message_zh"].as_str().unwrap();
        assert!(message.contains("更新源未配置"), "白话提示: {message}");
        assert!(message.contains("离线") || message.contains("不会联网"));
        assert_eq!(value["auto"], false);
        assert_eq!(value["network_request_sent"], false);
        assert_eq!(value["current_version"], env!("CARGO_PKG_VERSION"));
        // 坏版本号也要给白话原因，而不是 panic（"0.1.x" 不是合法 semver 子集）。
        let broken = about::check_updates_with("0.1.x", Some("F:/nope"), None, "2026-10-14T12:00:00Z");
        assert_eq!(broken["status"], "version_unreadable");
        assert!(broken["message_zh"].as_str().unwrap().contains("无法解析"));
    }

    /// 合成更新包（一次性测试钥匙）：正向走通三重校验；
    /// 同一份包没有钥匙（发布版占位公钥）→ 一律拒绝。全程只读本地目录。
    #[test]
    fn check_updates_verifies_a_signed_local_pack_and_refuses_without_keys() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-update-check-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let pack = root.join("pack");
        fs::create_dir_all(&pack).unwrap();
        let asset = b"controlled-update-asset, never executed";
        fs::write(pack.join("HuaiDJToolbox.exe"), asset).unwrap();
        let seed = [7u8; 32];
        let public = huaidj_update_core::ed25519::public_key_from_seed(&seed);
        let mut manifest = json!({
            "schema": "mixtape.update-manifest.v1",
            "channel": "stable",
            "version": "0.9.0",
            "published_at": "2026-11-01T00:00:00Z",
            "assets": [{
                "kind": "full",
                "name": "HuaiDJToolbox.exe",
                "size": asset.len(),
                "sha256": huaidj_update_core::sha256::hash_bytes(asset),
                "url": "HuaiDJToolbox.exe"
            }]
        });
        let unsigned: huaidj_update_core::manifest::Manifest =
            huaidj_update_core::manifest::parse(manifest.to_string().as_bytes()).unwrap();
        let signature = huaidj_update_core::ed25519::sign(&huaidj_update_core::manifest::canonical_payload(&unsigned), &seed);
        manifest["signature"] = json!({"alg": "ed25519", "key_id": "e4-synthetic", "value": huaidj_update_core::hex_encode(&signature)});
        fs::write(pack.join("mixtape.update-manifest.json"), manifest.to_string()).unwrap();

        let ring = huaidj_update_core::keyring::Keyring::with_extra_key("e4-synthetic", &huaidj_update_core::hex_encode(&public)).unwrap();
        let value = about::check_updates_with(
            env!("CARGO_PKG_VERSION"),
            Some(pack.to_str().unwrap()),
            Some(ring),
            "2026-10-14T12:00:00Z",
        );
        assert_eq!(value["status"], "update_available", "{value}");
        assert_eq!(value["exit_code"], 0);
        assert_eq!(value["available_version"], "0.9.0");
        assert_eq!(value["key_id"], "e4-synthetic");
        assert_eq!(value["auto"], false);

        // 没有测试钥匙（发布路径是占位公钥）：同一份包被拒，且不是"已是最新"。
        let refused = about::check_updates_with(
            env!("CARGO_PKG_VERSION"),
            Some(pack.to_str().unwrap()),
            None,
            "2026-10-14T12:00:00Z",
        );
        assert_eq!(refused["status"], "refused", "{refused}");
        assert_eq!(refused["exit_code"], 4);
        assert!(refused["message_zh"].as_str().unwrap().contains("签名"));

        // 目录仍然只读：合成包里的资产一个字节没变。
        assert_eq!(fs::read(pack.join("HuaiDJToolbox.exe")).unwrap(), asset);
        let staged = root.join("updates");
        assert!(!staged.exists(), "check 不得写任何目录");
        fs::remove_dir_all(&root).ok();
    }

    /// 诊断信息脱敏：只有版本/指纹/位置，用户名与曲目内容一律不出现。
    #[test]
    fn diagnostics_are_sanitized_and_never_carry_user_content() {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:/Users/tester".into());
        let exe = Path::new(&home).join("HuaiDJToolbox").join("HuaiDJToolbox.exe");
        let logs = Path::new(&home).join("HuaiDJToolbox");
        let sha = "d7bf440f6ef713d02bdafdcfa841a140ee09f7148f9009510d3314d5f1147b19";
        let text = about::diagnostics(&exe, &logs, true, &about::updates(), sha);
        assert!(text.contains("已脱敏"));
        assert!(text.contains(env!("CARGO_PKG_VERSION")));
        assert!(text.contains(sha), "构建指纹要包含当前程序文件的校验值");
        assert!(text.contains(about::MODEL_REVISION));
        assert!(text.contains("不含曲目清单"));
        assert!(text.contains("本次已提供"), "密钥只报有无");
        assert!(!text.contains(".wav") && !text.contains(".mp3"), "诊断里不得出现曲目");
        if let Ok(profile) = std::env::var("USERPROFILE") {
            assert!(!text.contains(&profile.replace('\\', "\\")), "主页路径必须脱敏");
            assert!(text.contains("%USERPROFILE%"), "脱敏后应使用环境变量占位符");
        }
        // mask_user_path 对用户名目录本身同样生效。
        if let Ok(user) = std::env::var("USERNAME") {
            let raw = format!("C:\\Users\\{user}\\Music\\demo.wav");
            let masked = about::mask_user_path(&raw);
            assert!(!masked.contains(&format!("\\Users\\{user}\\")), "{masked}");
        }
    }
}
