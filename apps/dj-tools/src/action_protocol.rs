// SPDX-License-Identifier: GPL-3.0-or-later
//! Q41「一套协议」：整个程序的能力共用**同一条**动作流水线。
//!
//! 病根（Q41 §一）：程序里原本是 7 套各自为政的小协议——每个能力自己发明
//! 「计划/审阅/确认」的动词与令牌字段名（`preview_sha256`/`confirmation_sha256`/
//! `request_id`/`adopted_plan_sha256`/`plan_sha256`/`analysis_sha256`/`scan_sha256`），
//! 于是前端只能逐个能力特判、每个页面各写一遍。这里把它收敛成一套：
//!
//! ```text
//! Select(scope) → Plan(capability, scope)[plan_token] → Review(plan_token, decisions)
//!   → Apply(plan_token[, confirmation_token]) → Result{ok, failed[], next, undo} → Undo(undo_id)
//! ```
//!
//! 统一项（替代那 7 套）：
//! 1. **一种令牌** `plan_token`（唯一；破坏性动作再从它派生一个 `confirmation_token`）。
//!    错的 / 过期的 / 跨能力的令牌**一律拒绝**，而且上屏文案**统一**（`code` 只进技术详情）。
//! 2. **一种事件** `progress{step,total,current,label}` / `notice` / `result{ok,failed[],next,undo}`
//!    / `error{code,human}`：人话层（`human`）与诊断层（`code`）分离。
//! 3. **两个核心状态槽** `selection`（来源 + 选中集）与 `session`（当前计划/进度/结果/撤销）；
//!    能力私有状态收进 `capability_state[id]`，同一生命周期（新会话清空）。
//! 4. **一处撤销** `Undo(undo_id)`：外壳实现一次，能力只登记「可撤销 / 不可撤销」。
//!
//! 边界：本模块只有内存状态，不读曲库、不打开音频、不联网、不写任何文件；
//! 真正的执行由外壳（`Controller`）在通过本模块的校验之后调用既有后端完成。
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// 统一流水线骨架（与 `capability_registry::PIPELINE` 的「计划/确认/执行/结果/记录」一一对应，
/// 这里多一个「选择」在最前面、一个「撤销」在最后）。
pub const STEPS: [&str; 6] = ["选择", "计划", "确认", "执行", "结果", "撤销"];
/// 逐项进度事件属于哪一步。
pub const EXECUTE_STEP: &str = "执行";

/// 令牌失败**统一文案**：错令牌、过期令牌、跨能力令牌、确认令牌不匹配都用这一句。
pub const TOKEN_FAILED_HUMAN: &str =
    "这个计划已经失效了，请重新生成计划。这一步只读，不会改动任何东西。";
/// 同一个计划被重复执行时的明确拒绝（幂等：第二次不重复执行）。
pub const TOKEN_CONSUMED_HUMAN: &str = "这个计划已经执行过了。要再做一次，请重新生成计划。";
/// 会改动东西的能力：执行前必须有一次确认。
pub const NEEDS_CONFIRMATION_HUMAN: &str = "这一步会改动东西，需要你先确认一次。确认之前不会执行。";
/// 写库门（用户没打开时绝不写入）。
pub const WRITE_GATE_CLOSED_HUMAN: &str =
    "写库开关没有打开：这次不会写入曲库。要写入请在设置里明确打开写库，并让 rekordbox 完全退出。";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolError {
    /// 技术诊断码：只进「技术详情」，不上屏。
    pub code: &'static str,
    /// 上屏的**人话**文案。
    pub human: String,
}

impl ProtocolError {
    pub fn new(code: &'static str, human: impl Into<String>) -> Self {
        Self { code, human: human.into() }
    }
    /// 令牌类失败：不同原因（错/过期/跨能力/确认不匹配）文案必须一模一样，只有 code 不同。
    pub fn token_failed(code: &'static str) -> Self {
        Self::new(code, TOKEN_FAILED_HUMAN)
    }
    pub fn value(&self) -> Value {
        json!({"event":"error","code":self.code,"human":self.human})
    }
    /// 上屏只允许用这一句。
    pub fn human(&self) -> &str {
        &self.human
    }
}

impl From<ProtocolError> for String {
    fn from(e: ProtocolError) -> String {
        e.human
    }
}

pub type ProtocolResult<T> = std::result::Result<T, ProtocolError>;

/// 统一事件里的逐项进度（`current` 单调不减且 ≤ `total`；`total` 与计划声明一致）。
pub fn progress_event(current: u64, total: u64, label: &str) -> Value {
    json!({"event":"progress","step":EXECUTE_STEP,"total":total,"current":current,"label":label})
}
pub fn notice_event(text: &str) -> Value {
    json!({"event":"notice","text":text})
}
/// 「停止」把待执行项交回给界面时用；已完成项保留在会话里。
pub fn stop_requested(flag: &AtomicBool) -> bool {
    flag.load(Ordering::SeqCst)
}

/// 结果里的未完成项：**每项都必须**带人话原因与下一步（缺一个就拒绝出结果）。
#[derive(Debug, Clone)]
pub struct FailedItem {
    pub item: String,
    pub human: String,
    pub next: String,
}

impl FailedItem {
    pub fn new(item: impl Into<String>, human: impl Into<String>, next: impl Into<String>) -> Self {
        Self { item: item.into(), human: human.into(), next: next.into() }
    }
    fn value(&self) -> Value {
        json!({"item":self.item,"human":self.human,"next":self.next})
    }
    fn complete(&self) -> bool {
        !self.item.trim().is_empty()
            && !self.human.trim().is_empty()
            && !self.next.trim().is_empty()
    }
}

/// 通用计划对象：任何能力都用这一份形状（能力只能填内容，不能改骨架）。
#[derive(Debug, Clone)]
pub struct Plan {
    pub capability: String,
    pub name: String,
    pub scope: String,
    pub total: u64,
    /// 计划步骤**永远只读**（Q41 §七 断言 1）——执行是 `Apply` 的事。
    pub read_only: bool,
    pub risk: String,
    pub gates: Vec<String>,
    pub plan_text: String,
    pub evidence: Value,
    pub token: String,
    /// 破坏性动作从 `plan_token` 派生；只读能力没有这一项。
    pub confirmation_token: Option<String>,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
}

impl Plan {
    pub fn value(&self) -> Value {
        json!({
            "capability": self.capability,
            "name": self.name,
            "scope": self.scope,
            "total": self.total,
            "read_only": self.read_only,
            "risk": self.risk,
            "gates": self.gates,
            "plan_text": self.plan_text,
            "evidence": self.evidence,
            "token": self.token,
            "confirmation_token": self.confirmation_token,
            "issued_at_ms": self.issued_at_ms,
            "expires_at_ms": self.expires_at_ms,
        })
    }
}

/// 状态槽 1：来源 + 选中集（唯一真源；「将处理 N 首」只从这里算）。
#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub source: String,
    pub playlists: Vec<String>,
    pub tracks: Vec<String>,
    pub count: u64,
}

impl Selection {
    pub fn value(&self) -> Value {
        json!({"source":self.source,"playlists":self.playlists,"tracks":self.tracks,"count":self.count})
    }
}

/// 状态槽 2：当前会话（计划 / 进度 / 结果 / 撤销 / 最近一个统一事件）。
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub capability: Option<String>,
    pub plan: Option<Value>,
    pub reviewed: Option<Vec<Value>>,
    pub applied: bool,
    pub current: u64,
    pub total: u64,
    pub result: Option<Value>,
    pub undo: Option<Value>,
    pub last_event: Option<Value>,
    pub last_error: Option<Value>,
}

impl Session {
    pub fn value(&self) -> Value {
        json!({
            "capability": self.capability,
            "plan": self.plan,
            "reviewed": self.reviewed,
            "applied": self.applied,
            "current": self.current,
            "total": self.total,
            "result": self.result,
            "undo": self.undo,
            "last_event": self.last_event,
            "last_error": self.last_error,
        })
    }
}

#[derive(Debug, Clone)]
pub struct UndoRecord {
    pub undo_id: String,
    pub capability: String,
    pub label: String,
    pub items: u64,
}

/// 一套协议的全部内存状态。
pub struct Protocol {
    pub selection: Selection,
    pub session: Session,
    capability_state: BTreeMap<String, Value>,
    plans: BTreeMap<String, Plan>,
    consumed: BTreeSet<String>,
    undos: BTreeMap<String, UndoRecord>,
    undo_used: BTreeSet<String>,
    /// 只读自证：外壳每次真正写入前都要 `note_write`；只读路径必须保持为空。
    writes: Vec<String>,
    /// 统一事件的流水账（人话 + code），供结果卡与「记录」使用。
    events: Vec<Value>,
    seq: u64,
    ttl_ms: u64,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 计划令牌有效期（默认 30 分钟；过期即拒绝，必须重新出计划）。
pub const DEFAULT_TTL_MS: u64 = 30 * 60 * 1000;

impl Default for Protocol {
    fn default() -> Self {
        Self::new()
    }
}

impl Protocol {
    pub fn new() -> Self {
        Self::with_clock(DEFAULT_TTL_MS, Arc::new(system_now_ms))
    }
    /// 供测试注入时钟（过期令牌的时间推进不需要真的等）。
    pub fn with_clock(ttl_ms: u64, clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self {
            selection: Selection::default(),
            session: Session::default(),
            capability_state: BTreeMap::new(),
            plans: BTreeMap::new(),
            consumed: BTreeSet::new(),
            undos: BTreeMap::new(),
            undo_used: BTreeSet::new(),
            writes: Vec::new(),
            events: Vec::new(),
            seq: 0,
            ttl_ms,
            clock,
        }
    }
    pub fn now_ms(&self) -> u64 {
        (self.clock)()
    }
    /// 真正发生写入时由外壳登记（只读能力的路径上必须一直是空的）。
    pub fn note_write(&mut self, what: impl Into<String>) {
        self.writes.push(what.into());
    }
    pub fn writes(&self) -> &[String] {
        &self.writes
    }
    pub fn events(&self) -> &[Value] {
        &self.events
    }
    pub fn capability_state(&self) -> &BTreeMap<String, Value> {
        &self.capability_state
    }
    /// 能力私有状态：受同一生命周期管理（新会话/重选来源即清空）。
    pub fn remember(&mut self, capability: &str, value: Value) {
        self.capability_state.insert(capability.to_owned(), value);
    }

    /// `Select(scope)`：换来源 = 新会话（计划、进度、结果、撤销与能力私有状态全部清空）。
    pub fn select(&mut self, source: &str, playlists: Vec<String>, tracks: Vec<String>) -> Value {
        let count = tracks.len() as u64;
        self.select_counted(source, playlists, tracks, count)
    }
    /// 同上，但总数由外壳按真实数据给出（曲库来源时是全库/所选歌单的真实曲目数）。
    pub fn select_counted(
        &mut self,
        source: &str,
        playlists: Vec<String>,
        tracks: Vec<String>,
        count: u64,
    ) -> Value {
        let mut playlists = playlists;
        playlists.sort();
        playlists.dedup();
        self.selection = Selection { source: source.to_owned(), playlists, tracks, count };
        self.session = Session::default();
        self.capability_state.clear();
        let event = notice_event(&format!(
            "范围已选定：{} · {} 首。",
            self.selection.source, self.selection.count
        ));
        self.events.push(event.clone());
        self.session.last_event = Some(event.clone());
        event
    }

    fn registry_entry(capability: &str) -> Option<&'static capability_registry::Capability> {
        capability_registry::entries().iter().find(|c| c.id == capability)
    }

    /// `Plan(capability, scope)`：只读。产出通用计划对象 + 唯一 `plan_token`。
    pub fn plan(
        &mut self,
        capability: &str,
        scope: &str,
        total: u64,
        evidence: Value,
    ) -> ProtocolResult<Plan> {
        let entry = Self::registry_entry(capability).ok_or_else(|| {
            ProtocolError::new("unknown_capability", "这个功能不在本程序的能力表里。")
        })?;
        let issued_at_ms = self.now_ms();
        self.seq += 1;
        let digest = huaidj_batch_workflow::hash(
            format!(
                "{}|{}|{}|{}|{}|{}",
                entry.id, scope, total, evidence, self.seq, issued_at_ms
            )
            .as_bytes(),
        );
        let token = format!("pt-{}-{}-{}", entry.id, self.seq, &digest[..16]);
        let confirmation_token = match entry.risk {
            capability_registry::Risk::ReadOnly => None,
            _ => Some(format!("ct-{}-{}", entry.id, &digest[..24])),
        };
        let plan = Plan {
            capability: entry.id.to_owned(),
            name: entry.name.to_owned(),
            scope: scope.to_owned(),
            total,
            read_only: true,
            risk: entry.risk.as_str().to_owned(),
            gates: entry.gates.iter().map(|g| (*g).to_owned()).collect(),
            plan_text: entry.plan_text.to_owned(),
            evidence,
            token: token.clone(),
            confirmation_token,
            issued_at_ms,
            expires_at_ms: issued_at_ms + self.ttl_ms,
        };
        // 换能力 = 换会话：上一个能力的计划/结果/撤销不再属于这次会话。
        if self.session.capability.as_deref() != Some(entry.id) {
            self.session = Session::default();
        }
        self.session.capability = Some(entry.id.to_owned());
        self.session.plan = Some(plan.value());
        self.session.applied = false;
        self.session.current = 0;
        self.session.total = total;
        self.session.result = None;
        self.session.undo = None;
        self.session.last_error = None;
        let event = notice_event(&plan.plan_text.clone());
        self.events.push(event.clone());
        self.session.last_event = Some(event);
        self.plans.insert(token, plan.clone());
        Ok(plan)
    }

    /// `Review(plan_token, decisions)`：用户逐项/整体决定（冲突必停由能力体现在 decisions 里）。
    pub fn review(&mut self, plan_token: &str, decisions: Vec<Value>) -> ProtocolResult<Value> {
        self.authorise(plan_token, false)?;
        self.session.reviewed = Some(decisions);
        let plan = self.plan_of(plan_token).cloned().ok_or_else(|| {
            ProtocolError::token_failed("plan_token_unknown")
        })?;
        let event = notice_event(&format!(
            "已确认 {} 项决定；{} 首里完成审阅的部分会照此执行。",
            self.session.reviewed.as_ref().map(|d| d.len()).unwrap_or(0),
            plan.total
        ));
        self.events.push(event.clone());
        self.session.last_event = Some(event.clone());
        Ok(event)
    }

    fn plan_of(&self, plan_token: &str) -> Option<&Plan> {
        self.plans.get(plan_token)
    }

    /// 令牌对应的计划（供外壳在执行前看清它属于哪个能力；不消费令牌）。
    pub fn plan_for_token(&self, plan_token: &str) -> Option<&Plan> {
        self.plans.get(plan_token)
    }

    /// 令牌校验：不存在 / 已过期 / 不属于当前会话的能力 → 一律拒绝，文案统一。
    fn authorise(&mut self, plan_token: &str, consume: bool) -> ProtocolResult<Plan> {
        let Some(plan) = self.plans.get(plan_token).cloned() else {
            let error = ProtocolError::token_failed("plan_token_unknown");
            self.session.last_error = Some(error.value());
            return Err(error);
        };
        if self.now_ms() >= plan.expires_at_ms {
            let error = ProtocolError::token_failed("plan_token_expired");
            self.session.last_error = Some(error.value());
            return Err(error);
        }
        if self.session.capability.as_deref() != Some(plan.capability.as_str()) {
            let error = ProtocolError::token_failed("plan_token_other_capability");
            self.session.last_error = Some(error.value());
            return Err(error);
        }
        if self.consumed.contains(plan_token) {
            let error = ProtocolError::new("plan_token_consumed", TOKEN_CONSUMED_HUMAN);
            self.session.last_error = Some(error.value());
            return Err(error);
        }
        if consume {
            self.consumed.insert(plan_token.to_owned());
        }
        Ok(plan)
    }

    /// `Apply(plan_token[, confirmation_token])`：校验令牌 → 允许执行。
    ///
    /// - 会改动东西的能力必须先拿到 `confirm`（计划里给的 `confirmation_token`）；
    /// - 写曲库类还要求写库门是开的（`gate_open`，由外壳按用户设置与实现给出），
    ///   门没开时**令牌不消费、什么也不做**；
    /// - 通过校验后令牌立即消费：同一个令牌再 `Apply` 一律拒绝（幂等）。
    pub fn begin_apply(
        &mut self,
        plan_token: &str,
        confirmation: Option<&str>,
        gate_open: bool,
    ) -> ProtocolResult<Plan> {
        let plan = self.authorise(plan_token, false)?;
        if let Some(expected) = plan.confirmation_token.as_deref() {
            if confirmation != Some(expected) {
                let error = ProtocolError::token_failed("confirmation_token_mismatch");
                self.session.last_error = Some(error.value());
                return Err(error);
            }
            if matches!(plan.risk.as_str(), "写曲库") && !gate_open {
                let error = ProtocolError::new("write_gate_closed", WRITE_GATE_CLOSED_HUMAN);
                self.session.last_error = Some(error.value());
                return Err(error);
            }
        } else if confirmation.is_some() {
            let error = ProtocolError::token_failed("confirmation_token_mismatch");
            self.session.last_error = Some(error.value());
            return Err(error);
        }
        // 通过全部校验 → 消费令牌（第二次 Apply 明确拒绝，不重复执行）。
        self.authorise(plan_token, true)?;
        self.session.applied = true;
        self.session.current = 0;
        self.session.total = plan.total;
        self.session.result = None;
        self.session.undo = None;
        self.session.last_error = None;
        let event = notice_event(&format!(
            "{}：开始执行（{} 首）。可以随时停止；已完成的部分会保留。",
            plan.name, plan.total
        ));
        self.events.push(event.clone());
        self.session.last_event = Some(event);
        Ok(plan)
    }

    /// 逐项进度：`current` 单调不减且 ≤ 计划声明的 `total`，否则拒收（异常不上屏）。
    pub fn progress(&mut self, current: u64, label: &str) -> ProtocolResult<Value> {
        if !self.session.applied {
            return Err(ProtocolError::new("no_active_apply", "还没有开始执行，进度无从谈起。"));
        }
        if current < self.session.current {
            return Err(ProtocolError::new("progress_not_monotonic", "进度倒退：这部分数据不作为结果。"));
        }
        if current > self.session.total {
            return Err(ProtocolError::new("progress_overflow", "进度超过计划声明的总数：这部分数据不作为结果。"));
        }
        self.session.current = current;
        let event = progress_event(current, self.session.total, label);
        self.events.push(event.clone());
        self.session.last_event = Some(event.clone());
        Ok(event)
    }

    /// `Result{ok, failed[], next, undo}`：未完成项必须带人话原因与下一步；
    /// 结果必须交代「能不能撤销」（给 `undo_id`，或者明确 `undoable:false`）。
    pub fn finish(
        &mut self,
        ok: u64,
        failed: Vec<FailedItem>,
        next: &str,
        undoable: bool,
    ) -> ProtocolResult<Value> {
        if !self.session.applied {
            return Err(ProtocolError::new("no_active_apply", "还没有执行过，没有结果可给。"));
        }
        if next.trim().is_empty() {
            return Err(ProtocolError::new("next_step_missing", "结果必须告诉用户下一步做什么。"));
        }
        for item in &failed {
            if !item.complete() {
                return Err(ProtocolError::new(
                    "failed_item_incomplete",
                    "未完成项必须同时写清是哪一首、为什么、下一步怎么办。",
                ));
            }
        }
        let capability = self.session.capability.clone().unwrap_or_default();
        let undo = if undoable {
            let undo_id = format!("undo-{}-{}", capability, self.seq);
            self.undos.insert(
                undo_id.clone(),
                UndoRecord {
                    undo_id: undo_id.clone(),
                    capability: capability.clone(),
                    label: format!("撤销这次{}", capability_registry::entries().iter().find(|c| c.id == capability).map(|c| c.name).unwrap_or("处理")),
                    items: self.session.current,
                },
            );
            json!({"undo_id":undo_id,"state":"ready"})
        } else {
            json!({"undoable":false,"note":"这次没有改动任何东西，所以不需要撤销。"})
        };
        self.session.undo = Some(undo.clone());
        let result = json!({
            "event":"result",
            "ok":ok,
            "failed":failed.iter().map(FailedItem::value).collect::<Vec<_>>(),
            "next":next,
            "undo":undo,
            "capability":capability,
            "total":self.session.total,
            "done":self.session.current,
        });
        self.session.result = Some(result.clone());
        self.session.last_event = Some(result.clone());
        self.events.push(result.clone());
        Ok(result)
    }

    /// `Undo(undo_id)`：外壳实现一次；能力只登记过「可撤销」。
    pub fn undo(&mut self, undo_id: &str) -> ProtocolResult<Value> {
        let Some(record) = self.undos.get(undo_id).cloned() else {
            return Err(ProtocolError::new(
                "undo_unknown",
                "没有找到这次撤销的记录：可能已经撤销过，或者这已经不是同一次会话。",
            ));
        };
        if self.undo_used.contains(undo_id) {
            return Err(ProtocolError::new("undo_consumed", "这次撤销已经做过了。"));
        }
        self.undo_used.insert(undo_id.to_owned());
        let result = json!({
            "event":"result",
            "ok":0,
            "failed":[],
            "next":"撤销完成；记录里留了这一笔，方便你回去核对。",
            "undo":{"undo_id":record.undo_id,"state":"undone"},
            "capability":record.capability,
        });
        self.session.undo = Some(json!({"undo_id":record.undo_id,"state":"undone"}));
        self.session.last_event = Some(result.clone());
        self.events.push(notice_event(&format!("已经撤销：{}。", record.label)));
        self.events.push(result.clone());
        Ok(result)
    }

    /// 状态槽与统一事件的当前值（进视图；字段名稳定，供自动化核对）。
    pub fn value(&self) -> Value {
        json!({
            "schema": "mixtape.dj-protocol-state.v1",
            "selection": self.selection.value(),
            "session": self.session.value(),
            "capability_state": self.capability_state,
            "undo": self.undos.values().map(|u| json!({
                "undo_id":u.undo_id,
                "capability":u.capability,
                "label":u.label,
                "items":u.items,
                "used":self.undo_used.contains(&u.undo_id),
            })).collect::<Vec<_>>(),
            "writes": self.writes,
            "events": self.events,
        })
    }
}

/// 旧动词 → 新协议（薄映射）：旧动作名保留一个版本周期，转发到同一套协议。
/// 第二个字段是它在新协议里属于哪一步，第三个字段是能力 id（"选择" 类为 `None`）。
pub const LEGACY_ACTIONS: [(&str, &str, Option<&str>); 40] = [
    ("add_files", "计划", Some("bring_in")),
    ("convert", "执行", Some("bring_in")),
    ("set_output", "计划", Some("bring_in")),
    ("scan_files", "计划", Some("health")),
    ("quality", "计划", Some("health")),
    ("cover", "计划", Some("cover")),
    ("scan_covers", "计划", Some("cover")),
    ("complete_covers", "执行", Some("cover")),
    ("cover_library_write", "执行", Some("cover")),
    ("preview_cover", "计划", Some("cover")),
    ("review_cover", "确认", Some("cover")),
    ("apply_cover", "执行", Some("cover")),
    ("search_cover", "计划", Some("cover")),
    ("search_cover_batch", "计划", Some("cover")),
    ("resume_cover_batch", "执行", Some("cover")),
    ("read_file_covers", "计划", Some("cover")),
    ("preview_file_cover", "计划", Some("cover")),
    ("review_file_cover", "确认", Some("cover")),
    ("apply_file_cover", "执行", Some("cover")),
    ("suggestions", "计划", Some("classify")),
    ("review_styles", "确认", Some("classify")),
    ("check_style_sources", "计划", Some("classify")),
    ("analyze_organization", "计划", Some("classify")),
    ("review_organization", "确认", Some("classify")),
    ("preview_organization_apply", "确认", Some("classify")),
    ("apply_organization", "执行", Some("classify")),
    ("preview_organization_restore", "确认", Some("classify")),
    ("restore_organization", "撤销", Some("classify")),
    ("classify_run", "计划", Some("classify")),
    ("classify_online", "计划", Some("classify")),
    ("classify_resolve", "确认", Some("classify")),
    ("classify_write_plan", "计划", Some("classify")),
    ("rb_import_discover", "计划", Some("to_library")),
    ("rb_import_select", "计划", Some("to_library")),
    ("rb_import_plan", "计划", Some("to_library")),
    ("rb_import_db_plan", "计划", Some("to_library")),
    ("rb_import_gate", "计划", Some("to_library")),
    ("scan_library", "计划", Some("health")),
    ("scan_playlists", "计划", Some("health")),
    ("check_updates", "计划", Some("settings.update")),
];

/// 旧动作名 → 能力 id（薄映射的查表入口）。
pub fn legacy_capability(action: &str) -> Option<&'static str> {
    LEGACY_ACTIONS
        .iter()
        .find(|(name, _, _)| *name == action)
        .and_then(|(_, _, capability)| *capability)
}

/// `--describe-ui` 里新增的协议字段（只增不改既有字段名）。
pub fn contract_value() -> Value {
    json!({
        "schema": "mixtape.dj-action-protocol.v1",
        "source_of_truth": "apps/dj-tools/src/action_protocol.rs",
        "steps": STEPS,
        "token": {
            "name": "plan_token",
            "destructive_derivative": "confirmation_token",
            "rules": [
                "唯一：每个计划恰好一个令牌",
                "错的 / 过期的 / 跨能力的令牌一律拒绝，上屏文案统一",
                "同一个令牌只允许成功执行一次（第二次明确拒绝）",
                "禁止新增任何私有 *_sha256 确认令牌",
            ],
        },
        "events": {
            "progress": {"shape": ["step", "total", "current", "label"], "rule": "current 单调不减且 ≤ total；total 与计划声明一致"},
            "notice": {"shape": ["text"]},
            "result": {"shape": ["ok", "failed", "next", "undo"], "rule": "failed 每项含人话原因与下一步；undo 给 undo_id 或明确不可撤销"},
            "error": {"shape": ["code", "human"], "rule": "human 上屏；code 只进技术详情"},
        },
        "slots": {
            "selection": "来源 + 选中集（唯一真源）",
            "session": "当前计划 / 进度 / 结果 / 撤销",
            "capability_state": "能力私有状态（受同一生命周期：新会话清空）",
        },
        "undo": {"action": "protocol_undo", "rule": "外壳实现一次；能力只登记可撤销 / 不可撤销"},
        "legacy_actions": LEGACY_ACTIONS.len(),
        "legacy_rule": "旧动作名保留一个版本周期，作为薄映射转发到同一套协议",
    })
}

pub fn exec() -> Result<()> {
    println!("{}", contract_value());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability_registry;
    use serde_json::json;

    fn capabilities() -> &'static [capability_registry::Capability] {
        capability_registry::entries()
    }

    /// 每个能力都要能被同一组断言跑一遍：这是 Q41 §七 的「对每个能力跑同一组」。
    fn fresh(total: u64) -> (Protocol, Plan) {
        let mut protocol = Protocol::new();
        protocol.select("音乐收藏", vec!["pl-1".into()], vec!["t-1".into(), "t-2".into()]);
        let plan = protocol
            .plan("health", "选中集", total, json!({"source":"音乐收藏"}))
            .unwrap();
        (protocol, plan)
    }

    fn plan_for(protocol: &mut Protocol, capability: &str, total: u64) -> Plan {
        protocol
            .plan(capability, "选中集", total, json!({"source":"音乐收藏","measured_by":"本次执行"}))
            .unwrap()
    }

    fn undoable_for(capability: &str) -> bool {
        let entry = capabilities().iter().find(|c| c.id == capability).unwrap();
        !entry.result.iter().any(|r| r.contains("不需要"))
    }

    /// 断言 1：Plan 只读——计划阶段不执行、不消费令牌、不登记任何写入。
    #[test]
    fn assertion_1_plan_is_read_only_for_every_capability() {
        for entry in capabilities() {
            let mut protocol = Protocol::new();
            protocol.select("音乐收藏", vec![], vec![]);
            let plan = protocol
                .plan(entry.id, entry.scope, 7, json!({"source":"音乐收藏"}))
                .unwrap();
            assert!(plan.read_only, "{}：计划步骤必须声明只读", entry.id);
            assert_eq!(plan.risk, entry.risk.as_str(), "{}", entry.id);
            assert_eq!(plan.total, 7, "{}：计划里的总数必须与声明一致", entry.id);
            assert!(
                protocol.writes().is_empty(),
                "{}：计划阶段不许发生任何写入（{:?}）",
                entry.id,
                protocol.writes()
            );
            assert_eq!(protocol.session.value()["applied"], false, "{}", entry.id);
            assert!(protocol.session.value()["result"].is_null(), "{}", entry.id);
            assert_eq!(plan.gates.len(), entry.gates.len(), "{}：门由注册表统一给出", entry.id);
        }
        // 令牌是唯一的：两次计划给两个不同的令牌，同一计划只有一个。
        let mut protocol = Protocol::new();
        protocol.select("音乐收藏", vec![], vec![]);
        let first = plan_for(&mut protocol, "cover", 3);
        let second = plan_for(&mut protocol, "cover", 3);
        assert_ne!(first.token, second.token);
        assert_eq!(protocol.value()["undo"], json!([]));
    }

    /// 断言 2：错的 / 过期的 / 跨能力的令牌一律拒绝，而且**上屏文案完全一致**。
    #[test]
    fn assertion_2_wrong_expired_and_cross_capability_tokens_share_one_wording() {
        for entry in capabilities() {
            // 错令牌
            let mut protocol = Protocol::new();
            protocol.select("音乐收藏", vec![], vec![]);
            let plan = plan_for(&mut protocol, entry.id, 3);
            let wrong = protocol
                .begin_apply("pt-这不是一个令牌", plan.confirmation_token.as_deref(), true)
                .expect_err("错令牌必须被拒绝");
            assert_eq!(wrong.code, "plan_token_unknown", "{}", entry.id);

            // 过期令牌：时钟推进过 TTL。
            let clock = Arc::new(std::sync::atomic::AtomicU64::new(1_000));
            let ticking = {
                let clock = clock.clone();
                Arc::new(move || clock.load(Ordering::SeqCst))
            };
            let mut expired_protocol = Protocol::with_clock(10, ticking.clone());
            expired_protocol.select("音乐收藏", vec![], vec![]);
            let expired_plan = plan_for(&mut expired_protocol, entry.id, 3);
            clock.store(1_000 + 11, Ordering::SeqCst);
            let expired = expired_protocol
                .begin_apply(&expired_plan.token, expired_plan.confirmation_token.as_deref(), true)
                .unwrap_err();

            // 跨能力令牌：先给这个能力出计划，再切到另一个能力，再拿旧令牌执行。
            let other = capabilities()
                .iter()
                .find(|c| c.id != entry.id)
                .unwrap()
                .id;
            let mut switched = Protocol::new();
            switched.select("音乐收藏", vec![], vec![]);
            let stale = plan_for(&mut switched, entry.id, 3);
            let _fresh = plan_for(&mut switched, other, 3);
            let cross = switched
                .begin_apply(&stale.token, stale.confirmation_token.as_deref(), true)
                .unwrap_err();

            // 三个原因是不同的 code（只进技术详情），但人话必须一模一样。
            assert_eq!(wrong.code, "plan_token_unknown");
            assert_eq!(expired.code, "plan_token_expired");
            assert_eq!(cross.code, "plan_token_other_capability");
            assert_eq!(wrong.human(), TOKEN_FAILED_HUMAN, "{}", entry.id);
            assert_eq!(expired.human(), TOKEN_FAILED_HUMAN, "{}", entry.id);
            assert_eq!(cross.human(), TOKEN_FAILED_HUMAN, "{}", entry.id);
            assert_eq!(expired.human(), cross.human());
            // 被拒绝的令牌没有被消费：什么都没执行。
            assert_eq!(switched.session.value()["applied"], false, "{}", entry.id);
            assert!(plan.token.starts_with(&format!("pt-{}-", entry.id)));
        }
    }

    /// 断言 3：同一个 `plan_token` 重复 Apply → 第二次明确拒绝，且不重复执行。
    #[test]
    fn assertion_3_repeat_apply_executes_once_and_then_refuses() {
        for entry in capabilities() {
            let mut protocol = Protocol::new();
            protocol.select("音乐收藏", vec![], vec![]);
            let plan = plan_for(&mut protocol, entry.id, 3);
            let confirmation = plan.confirmation_token.clone();
            protocol
                .begin_apply(&plan.token, confirmation.as_deref(), true)
                .unwrap();
            // 假装执行了两项（这里只记账，不碰磁盘）。
            let mut executed = 0u64;
            for current in 1..=2 {
                protocol.progress(current, "第 1 项").unwrap();
                executed += 1;
            }
            protocol
                .finish(executed, vec![], "剩下的下一次再跑。", undoable_for(entry.id))
                .unwrap();
            let again = protocol
                .begin_apply(&plan.token, confirmation.as_deref(), true)
                .unwrap_err();
            assert_eq!(again.code, "plan_token_consumed", "{}", entry.id);
            assert_eq!(again.human(), TOKEN_CONSUMED_HUMAN, "{}", entry.id);
            assert_eq!(executed, 2, "{}：第二次 Apply 不许再跑一遍", entry.id);
            assert!(protocol.writes().is_empty(), "{}", entry.id);
        }
    }

    /// 断言 4：进度单调（current 不减且 ≤ total），total 与计划声明一致。
    #[test]
    fn assertion_4_progress_is_monotonic_and_matches_the_plan() {
        for entry in capabilities() {
            let mut protocol = Protocol::new();
            protocol.select("音乐收藏", vec![], vec![]);
            let plan = plan_for(&mut protocol, entry.id, 5);
            protocol
                .begin_apply(&plan.token, plan.confirmation_token.as_deref(), true)
                .unwrap();
            for current in 1..=5 {
                let event = protocol.progress(current, "第 1 项").unwrap();
                assert_eq!(event["event"], "progress");
                assert_eq!(event["step"], EXECUTE_STEP);
                assert_eq!(event["total"], 5, "{}：total 必须与计划一致", entry.id);
                assert_eq!(event["current"], current, "{}", entry.id);
                assert!(!event["label"].as_str().unwrap_or("").is_empty());
            }
            assert_eq!(protocol.progress(6, "多出来的").unwrap_err().code, "progress_overflow");
            assert_eq!(protocol.progress(3, "倒回去").unwrap_err().code, "progress_not_monotonic");
            // 拒收异常事件不改变已完成进度。
            assert_eq!(protocol.session.value()["current"], 5, "{}", entry.id);
        }
    }

    /// 断言 5：执行中停止 ≤200ms 生效，已完成项保留、部分结果可读。
    #[test]
    fn assertion_5_stop_is_effective_within_200ms_and_keeps_finished_items() {
        for entry in capabilities() {
            let mut protocol = Protocol::new();
            protocol.select("音乐收藏", vec![], vec![]);
            let plan = plan_for(&mut protocol, entry.id, 4000);
            protocol
                .begin_apply(&plan.token, plan.confirmation_token.as_deref(), true)
                .unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let trigger = stop.clone();
            let canceller = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(5));
                trigger.store(true, Ordering::SeqCst);
            });
            let mut done = 0u64;
            let mut latency = None;
            for item in 1..=4000u64 {
                if stop_requested(&stop) {
                    latency = Some(std::time::Instant::now());
                    break;
                }
                protocol.progress(item, "第 1 项").unwrap();
                done += 1;
                std::thread::sleep(std::time::Duration::from_micros(20));
            }
            canceller.join().unwrap();
            let elapsed = latency.expect("停止必须被执行循环看到")
                .elapsed();
            assert!(done > 0, "{}：停止前必须已经有完成项", entry.id);
            // 完成的项保留：会话进度停在已完成的数量上，部分结果可读。
            assert_eq!(protocol.session.value()["current"], done, "{}", entry.id);
            let partial = protocol
                .finish(done, vec![], "先把没做完的放回清单，随时可以继续。", undoable_for(entry.id))
                .unwrap();
            assert_eq!(partial["done"], done, "{}", entry.id);
            assert!(
                elapsed < std::time::Duration::from_millis(200),
                "{}：停止要在 200ms 内生效（实际 {:?}）",
                entry.id,
                elapsed
            );
        }
    }

    /// 断言 6：结果每项含「人话原因 + 下一步」；给 `undo_id` 或明确「不可撤销」。
    #[test]
    fn assertion_6_results_carry_human_reason_next_step_and_undo_state() {
        for entry in capabilities() {
            let mut protocol = Protocol::new();
            protocol.select("音乐收藏", vec![], vec![]);
            let plan = plan_for(&mut protocol, entry.id, 4);
            protocol
                .begin_apply(&plan.token, plan.confirmation_token.as_deref(), true)
                .unwrap();
            protocol.progress(3, "第 1 项").unwrap();
            let undoable = undoable_for(entry.id);
            let result = protocol
                .finish(
                    2,
                    vec![FailedItem::new(
                        "某首歌",
                        "封面找不到合适的图（没有可核对的来源）",
                        "手动放一张封面，或者先跳过这一首",
                    )],
                    "还有 1 首要你决定；决定之后可以一次性写入。",
                    undoable,
                )
                .unwrap();
            assert_eq!(result["event"], "result");
            assert_eq!(result["ok"], 2);
            assert!(!result["next"].as_str().unwrap_or("").is_empty(), "{}", entry.id);
            for item in result["failed"].as_array().unwrap() {
                assert!(!item["human"].as_str().unwrap_or("").is_empty(), "{}", entry.id);
                assert!(!item["next"].as_str().unwrap_or("").is_empty(), "{}", entry.id);
                // 人话层不许出现实现术语。
                for term in ["sha256", "JSON", "null", "PANIC", "unwrap"] {
                    assert!(!item["human"].as_str().unwrap().contains(term), "{}", entry.id);
                }
            }
            if undoable {
                let undo_id = result["undo"]["undo_id"].as_str().unwrap();
                assert!(undo_id.starts_with("undo-"), "{}", entry.id);
                let undone = protocol.undo(undo_id).unwrap();
                assert_eq!(undone["undo"]["state"], "undone");
                assert_eq!(protocol.undo(undo_id).unwrap_err().code, "undo_consumed");
            } else {
                assert_eq!(result["undo"]["undoable"], false, "{}：只读能力必须明说不用撤销", entry.id);
            }
            assert_eq!(protocol.undo("undo-不存在").unwrap_err().code, "undo_unknown");
        }
        // 结构化约束：未完成项缺人话或下一步 → 拒绝出结果。
        let mut protocol = Protocol::new();
        protocol.select("音乐收藏", vec![], vec![]);
        let plan = plan_for(&mut protocol, "health", 1);
        protocol.begin_apply(&plan.token, None, true).unwrap();
        let incomplete = protocol
            .finish(0, vec![FailedItem::new("某首歌", "", "")], "下一步", false)
            .unwrap_err();
        assert_eq!(incomplete.code, "failed_item_incomplete");
        assert!(protocol.session.value()["result"].is_null());
    }

    /// 断言 7：代码层禁止新增私有 `*_sha256` 确认令牌；旧动作名保留（薄映射）。
    #[test]
    fn assertion_7_no_new_private_tokens_and_legacy_names_survive() {
        // 新协议自己只允许 plan_token / confirmation_token 两种名字。
        let protocol_source = include_str!("action_protocol.rs");
        // 断言本身不能在源码里写出那个后缀，否则会把自己抓出来。
        let suffix = ["_sha", "256"].concat();
        for line in protocol_source.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("pub ") && line.contains(&suffix) {
                panic!("协议层不许再出现私有 {suffix} 令牌字段：{line}");
            }
        }
        assert!(protocol_source.contains("plan_token"));
        assert!(protocol_source.contains("confirmation_token"));
        // Q41 §三 的 7 个历史令牌字段名一个都不能少（旧契约/自动化还在用）。
        let lib_source = include_str!("lib.rs");
        for legacy in [
            "preview_sha256",
            "confirmation_sha256",
            "request_id",
            "adopted_plan_sha256",
            "plan_sha256",
            "analysis_sha256",
            "scan_sha256",
        ] {
            assert!(lib_source.contains(legacy), "旧令牌字段名必须保留：{legacy}");
        }
        // 新动作只带 plan_token / undo_id，不带任何私有 sha 令牌。
        for action in ["ProtocolPlan", "ProtocolApply", "ProtocolUndo", "ProtocolReview"] {
            let block = lib_source
                .split(&format!("{} {{", action))
                .nth(1)
                .unwrap_or_else(|| panic!("{action} 必须存在（新协议的动作面）"));
            let head = block.split('}').next().unwrap_or("");
            assert!(!head.contains("_sha256"), "{action} 不许带私有 sha 令牌：{head}");
        }
        // 旧动作名 → 能力的薄映射：每一条都能查到，且能力都在注册表里。
        let ids: BTreeSet<&str> = capabilities().iter().map(|c| c.id).collect();
        for (legacy, step, capability) in LEGACY_ACTIONS {
            assert!(STEPS.contains(&step), "{legacy} 的步骤 {step} 不在统一流水线里");
            if let Some(capability) = capability {
                assert!(ids.contains(capability), "{legacy} 指向的能力 {capability} 不存在");
            }
        }
        assert_eq!(legacy_capability("scan_covers"), Some("cover"));
        assert_eq!(legacy_capability("apply_organization"), Some("classify"));
        assert_eq!(legacy_capability("rb_import_plan"), Some("to_library"));
        assert_eq!(legacy_capability("scan_playlists"), Some("health"));
    }

    /// 补充：写库/新建副本类没有确认令牌、写库门没开时一律不执行，令牌不消费。
    #[test]
    fn destructive_capabilities_need_confirmation_and_an_open_write_gate() {
        for entry in capabilities() {
            if entry.risk == capability_registry::Risk::ReadOnly {
                continue;
            }
            let mut protocol = Protocol::new();
            protocol.select("音乐收藏", vec![], vec![]);
            let plan = plan_for(&mut protocol, entry.id, 2);
            let confirmation = plan.confirmation_token.clone().expect("破坏性动作必须有确认令牌");
            // 没有确认令牌 → 统一拒绝文案。
            let missing = protocol.begin_apply(&plan.token, None, true).unwrap_err();
            assert_eq!(missing.human(), TOKEN_FAILED_HUMAN, "{}", entry.id);
            // 确认令牌不对 → 同一句人话。
            let wrong = protocol.begin_apply(&plan.token, Some("ct-别的"), true).unwrap_err();
            assert_eq!(wrong.human(), TOKEN_FAILED_HUMAN, "{}", entry.id);
            assert_eq!(wrong.code, "confirmation_token_mismatch");
            // 确认了但写库门没开 → 不执行，令牌不消费（用户之后还能用同一个计划）。
            if matches!(entry.risk, capability_registry::Risk::LibraryWrite) {
                let gated = protocol
                    .begin_apply(&plan.token, Some(confirmation.as_str()), false)
                    .unwrap_err();
                assert_eq!(gated.code, "write_gate_closed", "{}", entry.id);
                assert_eq!(gated.human(), WRITE_GATE_CLOSED_HUMAN);
                assert_eq!(protocol.session.value()["applied"], false, "{}", entry.id);
            }
            // 门开了、确认对了 → 才允许执行。
            protocol
                .begin_apply(&plan.token, Some(confirmation.as_str()), true)
                .unwrap();
            assert_eq!(protocol.session.value()["applied"], true, "{}", entry.id);
            assert!(protocol.writes().is_empty(), "{}：协议层自己不写任何东西", entry.id);
        }
    }

    /// 补充：两个核心槽 + 能力私有状态的生命周期（换来源即清空）。
    #[test]
    fn selection_and_session_slots_reset_private_state_on_new_selection() {
        let mut protocol = Protocol::new();
        protocol.select("音乐收藏", vec!["pl-b".into(), "pl-a".into(), "pl-a".into()], vec!["t-1".into()]);
        assert_eq!(protocol.selection.playlists, vec!["pl-a", "pl-b"]);
        assert_eq!(protocol.selection.count, 1);
        let plan = plan_for(&mut protocol, "cover", 1);
        protocol.remember("cover", json!({"scan":"已扫描"}));
        assert!(protocol.capability_state().contains_key("cover"));
        protocol.begin_apply(&plan.token, plan.confirmation_token.as_deref(), true).unwrap();
        protocol.progress(1, "第 1 项").unwrap();
        protocol.finish(1, vec![], "可以继续。", true).unwrap();
        assert!(protocol.session.result.is_some());
        // 换来源 = 新会话：计划/结果/撤销/私有状态全部清空。
        protocol.select("我的下载", vec![], vec!["f-1".into(), "f-2".into()]);
        assert_eq!(protocol.selection.count, 2);
        assert!(protocol.capability_state().is_empty());
        assert!(protocol.session.result.is_none());
        assert!(protocol.session.plan.is_none());
        assert_eq!(protocol.session.applied, false);
        // 旧令牌在新会话里也不认（同一句人话）。
        let stale = protocol.begin_apply(&plan.token, plan.confirmation_token.as_deref(), true).unwrap_err();
        assert_eq!(stale.human(), TOKEN_FAILED_HUMAN);
    }

    /// 补充：`--describe-ui` 的协议字段形状稳定（自动化靠它核对）。
    #[test]
    fn protocol_contract_is_published() {
        let contract = contract_value();
        assert_eq!(contract["schema"], "mixtape.dj-action-protocol.v1");
        assert_eq!(contract["steps"].as_array().unwrap().len(), 6);
        assert_eq!(contract["token"]["name"], "plan_token");
        assert_eq!(contract["token"]["destructive_derivative"], "confirmation_token");
        for event in ["progress", "notice", "result", "error"] {
            assert!(contract["events"][event].is_object(), "缺少统一事件 {event}");
        }
        assert_eq!(contract["legacy_actions"], LEGACY_ACTIONS.len());
        assert_eq!(fresh(2).1.total, 2);
    }

}
