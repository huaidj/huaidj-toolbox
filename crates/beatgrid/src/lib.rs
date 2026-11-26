//! `huaidj-beatgrid` — P6 Beatgrid / ANLZ 只读能力。
//!
//! 目标（对齐 C3 未迁移能力 P6）：
//! 1. **只读解析** rekordbox 分析文件 `share/PIONEER/USBANLZ/<uuid前3位>/<uuid其余>/ANLZ000*.DAT`
//!    （以及同目录的 `.EXT` / `.2EX`），输出 BPM、拍点数、拍格首拍位置、Cue/内存点数量等；
//! 2. **自算拍格**：从音频 PCM 自行估计 BPM 与拍位（常数速度模型），并与 ANLZ 内 BPM/拍位做对比；
//! 3. **绝不写入**：本 crate 不生成、不覆盖任何 rekordbox 文件（ANLZ/master.db/媒体文件），
//!    若要给出改库建议，只能输出“建议计划”JSON（dry-run，供人工审阅）。
//!
//! 边界（有意为之）：
//! - 只读；不联网；不 `cargo fmt` 全仓；不读写 `master.db`（那是 `rekordbox-scope` 的领地，
//!   本 crate 的“库内 BPM”口径 = rekordbox 自己写入 ANLZ 的分析值，可用 `claims` 子命令
//!   核对“库导出 JSON 声称的分析路径是否真的存在”）。
//! - `rekordcrate` 只作为内部解析实现，其类型不出现在本 crate 的公共 API 中
//!   （公共类型全部是本 crate 自己的 `serde` 结构）。

pub mod anlz;
pub mod compare;
pub mod fingerprint;
pub mod onset;
pub mod pcm;
pub mod plan;
pub mod synthetic;
pub mod tempo;

pub use anlz::{
    anlz_root_from_share, list_track_dirs, parse_anlz_bytes, parse_anlz_file, parse_track_dir,
    track_uuid_from_dir, AnlzBeat, AnlzBeatGrid, AnlzCue, AnlzCueList, AnlzFile, AnlzTrackDir,
};
pub use compare::{
    compare_audio_with_anlz, compare_decoded_with_anlz, compare_grids, octave_relation,
    Aggregates, GridCompare, GridRef, LibraryGridInfo, TrackComparison,
};
pub use onset::{onset_envelope, OnsetEnvelope};
pub use pcm::{decode_mono, decode_mono_limited, DecodedAudio};
pub use plan::{build_suggestion_plan, MissingAnalysis, SuggestionPlan, PLAN_SCHEMA};
pub use tempo::{estimate_constant_tempo, TempoCandidate, TempoEstimate, TempoOptions};

/// 本 crate 的对外承诺：任何入口都不会写入 rekordbox 目录结构。
pub const READ_ONLY_PROMISE: &str =
    "huaidj-beatgrid 只读：不生成/不覆盖任何 ANLZ、数据库或媒体文件；仅可显式写出报告 JSON";
