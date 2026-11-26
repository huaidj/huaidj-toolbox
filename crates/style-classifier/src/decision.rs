// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Three-source style decision core (model + online + existing library), pure
//! and offline-testable. Rules (Q8 §4):
//! 1. model and online map to the same official class -> `confirmed`
//!    ("模型+在线一致", can enter *建议应用*).
//! 2. model and online disagree -> `conflict`; STOP, emit a conflict card with
//!    both candidates and their basis, never auto-write.
//! 3. only one source -> `limited` (single source, suggestion only, user must
//!    confirm).
//! 4. neither source -> `unknown`; nothing is guessed or written.
//! 5. the existing rekordbox value (genre / MyTag / comment block) is shown as
//!    `库里现有：X，本次检测：Y`; it never decides on its own and never gets
//!    overwritten by this module.
//! Going offline (no online evidence fetched) skips source B but still produces
//! a verdict from the remaining sources.
use crate::taxonomy::{self, Taxonomy};
use crate::Candidate;
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
pub const DECISION_SCHEMA:&str="mixtape.style-decision.v1";
pub const EVIDENCE_SCHEMA:&str="mixtape.style-evidence.v1";
/// Online sources in priority order (Bandcamp first, per the 2026-10-14 rule).
/// musicbrainz 补入（2026-10-14 夜，D22 实测）：它是**当前唯一能真正取到证据**的主源
/// （实体/版本/时长核对 + release-group genres/tags，无 key，1 req/s）；
/// bandcamp 与 beatport 实测各自被机器人防护挡住（403，未绕过），保留在表内只为记录优先级意图。
/// 排名：bandcamp 3 > discogs 2 > musicbrainz 1 > beatport 0（低者仅在前者缺失时参与裁决）。
pub const ONLINE_SOURCES:&[&str]=&["bandcamp","discogs","musicbrainz","beatport"];
fn source_rank(source:&str)->u8 {match source {s if s==ONLINE_SOURCES[0]=>3,s if s==ONLINE_SOURCES[1]=>2,s if s==ONLINE_SOURCES[2]=>1,_=>0}}
#[derive(Deserialize,Serialize,Clone,Debug,PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OnlineTag{pub tag:String,pub source:String,#[serde(default)]pub score:f64}
#[derive(Deserialize,Serialize,Clone,Debug,Default,PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LibraryExisting{#[serde(default)]pub genre:Option<String>,#[serde(default)]pub mytags:Vec<String>,#[serde(default)]pub comment:Option<String>}
#[derive(Deserialize,Serialize,Clone,Debug,PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrackEvidence{pub id:String,#[serde(default)]pub online_available:bool,#[serde(default)]pub online:Vec<OnlineTag>,#[serde(default)]pub library:Option<LibraryExisting>,#[serde(default)]pub note:Option<String>}
#[derive(Deserialize,Serialize,Clone,Debug,PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Evidence{pub schema:String,#[serde(default)]pub note:Option<String>,pub tracks:Vec<TrackEvidence>}
#[derive(Serialize,Deserialize,Clone,Copy,Debug,PartialEq,Eq)]
#[serde(rename_all="snake_case")]
pub enum Verdict{Confirmed,Limited,Conflict,Unknown}
impl Verdict{pub fn as_str(&self)->&'static str {match self {Verdict::Confirmed=>"confirmed",Verdict::Limited=>"limited",Verdict::Conflict=>"conflict",Verdict::Unknown=>"unknown"}}}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct DecisionModel{pub class_name:String,pub family:String,pub cosine_similarity:f64,pub classes:Vec<String>,#[serde(skip_serializing_if="Option::is_none")]pub family_merge:Option<String>}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct OnlineClass{pub class_name:String,pub family:String,pub source:String,pub tag:String,pub score:f64}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct DecisionOnline{pub classes:Vec<OnlineClass>,pub unmatched_tags:Vec<String>,pub generic_tags_ignored:usize}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct DecisionLibrary{pub relation:String,pub existing:Vec<String>,#[serde(skip_serializing_if="Option::is_none")]pub detected:Option<String>,#[serde(skip_serializing_if="Option::is_none")]pub message:Option<String>,pub raw_genre:Option<String>,pub raw_mytags:Vec<String>,pub raw_comment:Option<String>}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct ConflictSide{pub class_name:String,pub family:String,pub detail:String,pub basis:String}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct ConflictChoice{pub source:String,pub class_name:String}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct ConflictCard{pub model:ConflictSide,pub online:ConflictSide,pub choices:Vec<ConflictChoice>,pub same_family:bool,pub user_action_required:bool,pub message:String}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct Decision{
    pub schema:String,
    pub verdict:Verdict,
    #[serde(skip_serializing_if="Option::is_none")]pub class_name:Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]pub family:Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]pub coarse_display:Option<String>,
    pub basis:Vec<String>,
    pub basis_text:String,
    pub apply_gate:String,
    pub auto_write:bool,
    pub requires_human_confirmation:bool,
    pub online_state:String,
    pub resolved_by_human:bool,
    #[serde(skip_serializing_if="Option::is_none")]pub model:Option<DecisionModel>,
    #[serde(skip_serializing_if="Option::is_none")]pub online:Option<DecisionOnline>,
    #[serde(skip_serializing_if="Option::is_none")]pub library:Option<DecisionLibrary>,
    #[serde(skip_serializing_if="Option::is_none")]pub conflict:Option<ConflictCard>,
    #[serde(skip_serializing_if="Option::is_none")]pub limited_reason:Option<String>,
    pub notes:Vec<String>,
}
impl Decision{
    /// No usable answer (held audio, failed decode, no evidence at all).
    pub fn no_result(reason:&str)->Decision {
        Decision{schema:DECISION_SCHEMA.into(),verdict:Verdict::Unknown,class_name:None,family:None,coarse_display:None,basis:vec![],basis_text:"依据不足".into(),apply_gate:"none".into(),auto_write:false,requires_human_confirmation:false,online_state:"skipped_offline".into(),resolved_by_human:false,model:None,online:None,library:None,conflict:None,limited_reason:Some(reason.into()),notes:vec![]}
    }
    fn with_class(tax:&Taxonomy,verdict:Verdict,class_name:&str,basis:Vec<String>,basis_text:&str,apply_gate:&str,limited_reason:Option<&str>,online_state:&str)->Result<Decision> {
        let entry=tax.find(class_name).ok_or_else(||anyhow::anyhow!("decision_class_not_official"))?;
        Ok(Decision{schema:DECISION_SCHEMA.into(),verdict,class_name:Some(entry.name.clone()),family:Some(entry.family.clone()),coarse_display:Some(taxonomy::coarse_display(&entry.name).into()),basis,basis_text:basis_text.into(),apply_gate:apply_gate.into(),auto_write:false,requires_human_confirmation:true,online_state:online_state.into(),resolved_by_human:false,model:None,online:None,library:None,conflict:None,limited_reason:limited_reason.map(str::to_owned),notes:vec![]})
    }
}
/// Library classes from existing genre / MyTags / the `[MIXTAPE]` comment block.
fn library_classes(tax:&Taxonomy,library:&LibraryExisting)->Vec<String> {
    let mut out=Vec::new();
    let mut push=|text:&str| {if let Some(entry)=tax.match_any(text) {let name=entry.name.clone();if !out.contains(&name) {out.push(name);}}};
    if let Some(genre)=&library.genre {push(genre);}
    for tag in &library.mytags {push(tag);}
    if let Some(comment)=&library.comment {if let Some(style)=crate::decision::parse_comment_style(comment) {push(&style);}}
    out
}
fn library_side(tax:&Taxonomy,library:&LibraryExisting,decided:Option<&str>)->DecisionLibrary {
    let existing=library_classes(tax,library);
    let relation=if existing.is_empty() {"absent".to_string()}else if let Some(name)=decided {if existing.iter().any(|c|c==name) {"agrees".to_string()}else {"differs".to_string()}}else {"not_compared".to_string()};
    let message=match (decided,existing.is_empty(),relation.as_str()) {
        (Some(name),false,"agrees")=>Some(format!("库里现有与本次检测一致：{name}")),
        (Some(name),false,_)=>Some(format!("库里现有：{}，本次检测：{name}",existing.join("、"))),
        (None,false,_)=>Some(format!("库里现有：{}（本次未形成检测结论）",existing.join("、"))),
        _=>None,
    };
    DecisionLibrary{relation,existing,detected:decided.map(str::to_owned),message,raw_genre:library.genre.clone(),raw_mytags:library.mytags.clone(),raw_comment:library.comment.clone()}
}
/// The core arbitration. `candidates` are the model suggestion for one track
/// (already official class names, best first); `evidence` is the optional
/// per-track online/library record. Pure function over its inputs.
pub fn decide(tax:&Taxonomy,candidates:&[Candidate],evidence:Option<&TrackEvidence>)->Result<Decision> {
    let mut model_classes=Vec::new();
    let mut model_side=None;
    for c in candidates {
        let entry=tax.find(&c.class_name).ok_or_else(||anyhow::anyhow!("model_candidate_not_official"))?;
        ensure!(c.cosine_similarity.is_finite() && (-1.00001..=1.00001).contains(&c.cosine_similarity),"model_candidate_score");
        if model_side.is_none() {model_side=Some(DecisionModel{class_name:entry.name.clone(),family:entry.family.clone(),cosine_similarity:c.cosine_similarity,classes:vec![],family_merge:None});}
        model_classes.push(entry.name.clone());
    }
    if let Some(model)=&mut model_side {
        model.classes=model_classes.clone();
        let refs:Vec<&str>=model_classes.iter().map(String::as_str).collect();
        model.family_merge=taxonomy::merge_family(&refs).map(|(family,_)|family);
    }
    let (online_state,online_classes,online_side)=match evidence {
        None=>( "skipped_offline".to_string(),Vec::new(),None),
        Some(ev)=>{
            ensure!(!(!ev.online_available && !ev.online.is_empty()),"evidence_online_state");
            let mut unmatched=Vec::new();let mut generic=0usize;let mut mapped:Vec<OnlineClass>=Vec::new();
            if ev.online_available {
                for item in &ev.online {
                    ensure!(!item.tag.trim().is_empty(),"evidence_tag_shape");
                    ensure!(ONLINE_SOURCES.contains(&item.source.as_str()),"evidence_source");
                    ensure!(item.score.is_finite(),"evidence_score");
                    if tax.is_uninformative(&item.tag) {generic+=1;continue;}
                    match tax.match_any(&item.tag) {
                        Some(entry)=>{
                            let candidate=OnlineClass{class_name:entry.name.clone(),family:entry.family.clone(),source:item.source.clone(),tag:item.tag.clone(),score:item.score};
                            match mapped.iter().position(|c|c.class_name==candidate.class_name) {
                                Some(i)=>{let better=source_rank(&candidate.source)>source_rank(&mapped[i].source)||(source_rank(&candidate.source)==source_rank(&mapped[i].source)&&candidate.score>mapped[i].score);if better {mapped[i]=candidate;}},
                                None=>mapped.push(candidate),
                            }
                        }
                        None=>unmatched.push(item.tag.clone()),
                    }
                }
                mapped.sort_by(|a,b|source_rank(&b.source).cmp(&source_rank(&a.source)).then(b.score.total_cmp(&a.score)).then(a.class_name.cmp(&b.class_name)));
            }
            let state=if !ev.online_available {"skipped_offline"}else if mapped.is_empty() {"no_usable_tags"}else {"consulted"};
            (state.to_string(),mapped.iter().map(|c|c.class_name.clone()).collect::<Vec<_>>(),Some(DecisionOnline{classes:mapped,unmatched_tags:unmatched,generic_tags_ignored:generic}))
        }
    };
    let library=evidence.and_then(|ev|ev.library.as_ref());
    let mut decision=match (model_classes.is_empty(),online_classes.is_empty()) {
        (false,false)=>{
            // Rule 1: same official class on both sides -> confirmed. Rule 2: stop.
            match model_classes.iter().find(|name|online_classes.iter().any(|o|o==*name)) {
                Some(agreed)=>{
                    let mut d=Decision::with_class(tax,Verdict::Confirmed,agreed,vec!["model".into(),"online".into()],"模型+在线一致","suggest_apply",None,&online_state)?;
                    d.notes.push("两个独立来源映射到同一官方类；仍需人工接受后才产生写入计划。".into());
                    d
                }
                None=>{
                    let model=model_side.as_ref().unwrap();
                    let online=online_side.as_ref().unwrap().classes.first().unwrap();
                    let same_family=model.family==online.family;
                    let card=ConflictCard{
                        model:ConflictSide{class_name:model.class_name.clone(),family:model.family.clone(),detail:format!("相似度 {:.4}",model.cosine_similarity),basis:"模型".into()},
                        online:ConflictSide{class_name:online.class_name.clone(),family:online.family.clone(),detail:format!("{} 标签 {}（{:.2}）",online.source,online.tag,online.score),basis:"在线".into()},
                        choices:vec![
                            ConflictChoice{source:"model".into(),class_name:model.class_name.clone()},
                            ConflictChoice{source:"online".into(),class_name:online.class_name.clone()},
                        ],
                        same_family,user_action_required:true,
                        message:format!("模型与在线来源冲突：模型={}，在线={}。请人工选择；不会自动写入。",model.class_name,online.class_name),
                    };
                    let mut d=Decision{schema:DECISION_SCHEMA.into(),verdict:Verdict::Conflict,class_name:None,family:None,coarse_display:None,basis:vec!["model".into(),"online".into()],basis_text:"模型与在线冲突".into(),apply_gate:"user_choice_required".into(),auto_write:false,requires_human_confirmation:true,online_state:online_state.clone(),resolved_by_human:false,model:None,online:None,library:None,conflict:Some(card),limited_reason:None,notes:vec!["冲突未解决前不产生结论、不写任何字段。".into()]};
                    if same_family {d.notes.push("两侧族系相同，仅风格名不同。".into());}
                    d
                }
            }
        }
        (false,true)=>{
            let model=model_side.as_ref().unwrap();
            let reason=match online_state.as_str() {"skipped_offline"=>"online_skipped_offline",_=>"online_no_usable_tags"};
            Decision::with_class(tax,Verdict::Limited,&model.class_name,vec!["model".into()],"单源：模型","user_confirm_only",Some(reason),&online_state)?
        }
        (true,false)=>{
            let online=online_side.as_ref().unwrap().classes.first().unwrap();
            Decision::with_class(tax,Verdict::Limited,&online.class_name,vec!["online".into()],"单源：在线","user_confirm_only",Some("model_unavailable"),&online_state)?
        }
        (true,true)=>{
            let reason=if online_state=="skipped_offline" {"insufficient_sources_offline"}else{"insufficient_sources"};
            let mut d=Decision::no_result(reason);
            d.online_state=online_state.clone();
            d
        }
    };
    decision.model=model_side;
    decision.online=online_side;
    if let Some(library)=library {decision.library=Some(library_side(tax,library,decision.class_name.as_deref()));}
    Ok(decision)
}
/// Turn a conflict into a human-resolved `limited` decision after the user
/// picks one side. The conflict card is kept for audit.
pub fn resolve_conflict(tax:&Taxonomy,decision:&Decision,choice:&str)->Result<Decision> {
    ensure!(decision.verdict==Verdict::Conflict && decision.conflict.is_some(),"not_a_conflict");
    let card=decision.conflict.as_ref().unwrap();
    let side=match choice {"model"=>&card.model,"online"=>&card.online,_=>anyhow::bail!("unknown_choice")};
    let mut resolved=Decision::with_class(tax,Verdict::Limited,&side.class_name,vec![choice.to_string(),"user_choice".into()],"人工从冲突中选择","user_confirm_only",Some("conflict_resolved_by_human"),&decision.online_state)?;
    resolved.resolved_by_human=true;
    resolved.model=decision.model.clone();resolved.online=decision.online.clone();
    resolved.conflict=decision.conflict.clone();
    resolved.notes=decision.notes.clone();
    resolved.notes.push("冲突已由人工选择解决；写入计划仍需逐字段确认。".into());
    if let Some(evidence_library)=decision.library.as_ref() {let _=evidence_library;}
    Ok(resolved)
}
// ---- Comment block ([MIXTAPE] ... [/MIXTAPE]) and write plan helpers -------
pub const COMMENT_OPEN:&str="[MIXTAPE]";
pub const COMMENT_CLOSE:&str="[/MIXTAPE]";
pub const WRITE_PLAN_SCHEMA:&str="mixtape.style-write-plan.v1";
/// Machine block carrying the official class name and the basis tokens.
pub fn comment_block(class_name:&str,basis:&[String])->String {
    format!("{COMMENT_OPEN}style={class_name}; source={}{COMMENT_CLOSE}",basis.join("+"))
}
/// Append-or-update the `[MIXTAPE]` block: user text and anything outside the
/// markers are preserved byte for byte; an existing machine block is replaced
/// in place (idempotent, no duplicates), otherwise the block is appended.
pub fn apply_comment_block(existing:&str,block:&str)->String {
    if let Some(open)=existing.rfind(COMMENT_OPEN) {
        if let Some(close)=existing[open..].find(COMMENT_CLOSE) {
            let end=open+close+COMMENT_CLOSE.len();
            let mut out=String::with_capacity(existing.len()+block.len());
            out.push_str(&existing[..open]);out.push_str(block);out.push_str(&existing[end..]);
            return out;
        }
        // Unterminated machine marker: never guess, append a fresh block.
    }
    if existing.trim().is_empty() {block.to_string()} else {format!("{} {block}",existing.trim_end())}
}
/// Parse the machine block (last one wins) into key=value pairs.
pub fn parse_comment_block(comment:&str)->Option<std::collections::BTreeMap<String,String>> {
    let open=comment.rfind(COMMENT_OPEN)?;
    let rest=&comment[open+COMMENT_OPEN.len()..];
    let close=rest.find(COMMENT_CLOSE)?;
    let mut out=std::collections::BTreeMap::new();
    for pair in rest[..close].split(';') {
        if let Some((key,value))=pair.split_once('=') {out.insert(key.trim().to_string(),value.trim().to_string());}
    }
    if out.is_empty() {None} else {Some(out)}
}
pub fn parse_comment_style(comment:&str)->Option<String> {parse_comment_block(comment).and_then(|m|m.get("style").cloned())}
#[derive(Deserialize,Serialize,Clone,Debug,Default,PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WriteAcceptance{pub genre:bool,pub mytag:bool,pub comment:bool}
#[derive(Deserialize,Serialize,Clone,Debug,Default,PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExistingFields{pub genre:Option<String>,pub mytags:Vec<String>,pub comment:Option<String>}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct FieldChange{pub target:String,#[serde(skip_serializing_if="Option::is_none")]pub before:Option<String>,pub after:String,#[serde(skip_serializing_if="Option::is_none")]pub note:Option<String>}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct MyTagChange{pub name:String,pub before:Vec<String>,pub after:Vec<String>,pub tables:Vec<String>,pub definition_required:bool}
#[derive(Serialize,Clone,Debug,PartialEq)]
pub struct StyleWritePlan{
    pub schema:String,
    pub id:String,
    pub verdict:String,
    pub class_name:String,
    pub family:String,
    pub basis:Vec<String>,
    pub basis_text:String,
    pub auto_write:bool,
    pub human_accepted:bool,
    pub resolved_by_human:bool,
    pub source_confidence:String,
    pub release_verified:bool,
    pub stamp:String,
    pub changes:Vec<FieldChange>,
    #[serde(skip_serializing_if="Option::is_none")]pub mytag:Option<MyTagChange>,
    #[serde(skip_serializing_if="Option::is_none")]pub conflict:Option<ConflictCard>,
    pub note:String,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum PlanRefusal{ConflictRequiresChoice,NoStyleDecision,NoFieldAccepted}
impl PlanRefusal{pub fn as_str(&self)->&'static str {match self {PlanRefusal::ConflictRequiresChoice=>"conflict_requires_user_choice",PlanRefusal::NoStyleDecision=>"no_style_decision",PlanRefusal::NoFieldAccepted=>"no_accepted_field"}}}
impl std::fmt::Display for PlanRefusal{fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {f.write_str(self.as_str())}}
/// Pure write-plan builder for the database importer. Only called after the
/// user accepted specific fields; model output alone never reaches this point.
/// Field mapping: style -> `djmdContent.Genre` (official class name), comment ->
/// `djmdContent.Commnt` (bracket block, user text preserved), MyTag ->
/// `djmdMyTag` definition + `djmdSongMyTag` association. Human values are marked
/// `note` when replaced, and untouched fields stay out of `changes`.
pub fn style_write_plan(tax:&Taxonomy,decision:&Decision,id:&str,existing:&ExistingFields,accept:&WriteAcceptance,stamp:&str)->Result<StyleWritePlan,PlanRefusal> {
    if decision.verdict==Verdict::Conflict && !decision.resolved_by_human {return Err(PlanRefusal::ConflictRequiresChoice);}
    let class_name=match &decision.class_name {Some(name)=>name.clone(),None=>return Err(PlanRefusal::NoStyleDecision)};
    let family=tax.find(&class_name).map(|c|c.family.clone()).ok_or(PlanRefusal::NoStyleDecision)?;
    if !(accept.genre||accept.mytag||accept.comment) {return Err(PlanRefusal::NoFieldAccepted);}
    let mut changes=Vec::new();
    if accept.genre {
        let note=match &existing.genre {
            Some(before) if !before.trim().is_empty() && before!=&class_name=>Some("existing_value_replaced_by_user_choice".to_string()),
            _=>None,
        };
        changes.push(FieldChange{target:"djmdContent.Genre".into(),before:existing.genre.clone().filter(|b|!b.trim().is_empty()),after:class_name.clone(),note});
    }
    if accept.comment {
        let block=comment_block(&class_name,&decision.basis);
        let after=apply_comment_block(existing.comment.as_deref().unwrap_or(""),&block);
        changes.push(FieldChange{target:"djmdContent.Commnt".into(),before:existing.comment.clone(),after,note:Some("bracket_block_appended_user_text_preserved".into())});
    }
    let mytag=if accept.mytag {
        let mut after=existing.mytags.clone();
        let definition_required=!after.iter().any(|t|t==&class_name);
        if definition_required {after.push(class_name.clone());}
        Some(MyTagChange{name:class_name.clone(),before:existing.mytags.clone(),after,tables:vec!["djmdMyTag".into(),"djmdSongMyTag".into()],definition_required})
    } else {None};
    Ok(StyleWritePlan{schema:WRITE_PLAN_SCHEMA.into(),id:id.into(),verdict:decision.verdict.as_str().into(),class_name,family,basis:decision.basis.clone(),basis_text:decision.basis_text.clone(),auto_write:false,human_accepted:true,resolved_by_human:decision.resolved_by_human,source_confidence:"unknown".into(),release_verified:false,stamp:stamp.into(),changes,mytag,conflict:decision.conflict.clone(),note:"只包含用户已接受的字段；未接受或人工保护的字段不产生变更。".into()})
}
#[cfg(test)]
mod tests {
    use super::*;
    fn tax()->Taxonomy {Taxonomy::official().unwrap()}
    fn candidates(names:&[(&str,f64)])->Vec<Candidate> {names.iter().map(|(n,s)|Candidate{class_name:(*n).into(),cosine_similarity:*s}).collect()}
    fn evidence(online:&[(&str,&str,f64)],library:Option<LibraryExisting>)->TrackEvidence {TrackEvidence{id:"1".into(),online_available:!online.is_empty()||library.is_some(),online:online.iter().map(|(t,s,sc)|OnlineTag{tag:(*t).into(),source:(*s).into(),score:*sc}).collect(),library,note:None}}
    #[test] fn model_and_online_same_class_is_confirmed() {
        let d=decide(&tax(),&candidates(&[("Electronic---Techno",0.44),("Electronic---Minimal Techno",0.41)]),Some(&evidence(&[("techno","bandcamp",0.8)],None))).unwrap();
        assert_eq!(d.verdict,Verdict::Confirmed);assert_eq!(d.class_name.as_deref(),Some("Electronic---Techno"));
        assert_eq!(d.basis_text,"模型+在线一致");assert_eq!(d.apply_gate,"suggest_apply");
        assert!(d.auto_write==false && d.requires_human_confirmation);
        assert_eq!(d.family.as_deref(),Some("Electronic"));
        assert_eq!(d.coarse_display.as_deref(),Some("Techno"));
    }
    #[test] fn model_and_online_disagreement_stops_with_a_conflict_card() {
        let d=decide(&tax(),&candidates(&[("Electronic---Techno",0.44)]),Some(&evidence(&[("deep house","bandcamp",0.9)],None))).unwrap();
        assert_eq!(d.verdict,Verdict::Conflict);assert!(d.class_name.is_none());
        assert_eq!(d.apply_gate,"user_choice_required");
        let card=d.conflict.unwrap();
        assert_eq!(card.model.class_name,"Electronic---Techno");assert_eq!(card.online.class_name,"Electronic---Deep House");
        assert_eq!(card.choices.len(),2);assert!(card.user_action_required);
        assert!(card.message.contains("不会自动写入"));
        assert_eq!(card.online.detail,"bandcamp 标签 deep house（0.90）");
    }
    #[test] fn single_model_source_is_limited_even_when_offline() {
        let d=decide(&tax(),&candidates(&[("Electronic---House",0.5)]),Some(&evidence(&[],None))).unwrap();
        assert_eq!(d.verdict,Verdict::Limited);assert_eq!(d.basis,vec!["model"]);assert_eq!(d.basis_text,"单源：模型");
        assert_eq!(d.apply_gate,"user_confirm_only");assert_eq!(d.online_state,"skipped_offline");
        assert_eq!(d.limited_reason.as_deref(),Some("online_skipped_offline"));
        let no_evidence=decide(&tax(),&candidates(&[("Electronic---House",0.5)]),None).unwrap();
        assert_eq!(no_evidence.verdict,Verdict::Limited);
        assert_eq!(no_evidence.class_name.as_deref(),Some("Electronic---House"));
        assert_eq!(no_evidence.online_state,"skipped_offline");
    }
    #[test] fn single_online_source_is_limited_and_generic_tags_are_filtered() {
        let d=decide(&tax(),&candidates(&[]),Some(&evidence(&[("bandcamp","bandcamp",0.5),("vinyl","bandcamp",0.4),("ukg","bandcamp",0.7)],None))).unwrap();
        assert_eq!(d.verdict,Verdict::Limited);assert_eq!(d.basis,vec!["online"]);
        assert_eq!(d.class_name.as_deref(),Some("Electronic---UK Garage"));
        assert_eq!(d.limited_reason.as_deref(),Some("model_unavailable"));
        let online=d.online.unwrap();
        assert_eq!(online.generic_tags_ignored,2);assert!(online.unmatched_tags.is_empty());
    }
    #[test] fn no_source_at_all_stays_unknown_and_is_never_written() {
        let d=decide(&tax(),&candidates(&[]),None).unwrap();
        assert_eq!(d.verdict,Verdict::Unknown);assert!(d.class_name.is_none());
        assert_eq!(d.apply_gate,"none");assert!(!d.auto_write);assert!(!d.requires_human_confirmation);
        let d=decide(&tax(),&candidates(&[]),Some(&evidence(&[("someunsupportedtag","bandcamp",0.3)],None))).unwrap();
        assert_eq!(d.verdict,Verdict::Unknown);
        assert_eq!(d.online_state,"no_usable_tags");
    }
    #[test] fn library_value_is_surfaced_but_never_decides() {
        let library=LibraryExisting{genre:Some("House".into()),mytags:vec!["老派".into()],comment:Some("现场录音 [MIXTAPE]style=Funk / Soul---Disco; source=model[/MIXTAPE]".into())};
        let d=decide(&tax(),&candidates(&[("Electronic---Techno",0.4)]),Some(&evidence(&[],Some(library.clone())))).unwrap();
        let lib=d.library.unwrap();
        assert_eq!(lib.relation,"differs");
        assert_eq!(lib.existing,vec!["Electronic---House","Funk / Soul---Disco"]);
        assert!(lib.message.unwrap().contains("库里现有"));
        // Library-only evidence cannot become a conclusion.
        let d=decide(&tax(),&candidates(&[]),Some(&evidence(&[],Some(library)))).unwrap();
        assert_eq!(d.verdict,Verdict::Unknown);
        assert_eq!(d.library.unwrap().relation,"not_compared");
    }
    #[test] fn library_agreement_is_reported_as_such() {
        let library=LibraryExisting{genre:Some("Electronic---House".into()),mytags:vec![],comment:None};
        let d=decide(&tax(),&candidates(&[("Electronic---House",0.4)]),Some(&evidence(&[],Some(library)))).unwrap();
        let lib=d.library.unwrap();
        assert_eq!(lib.relation,"agrees");assert!(lib.message.unwrap().contains("一致"));
    }
    #[test] fn source_priority_prefers_bandcamp_and_conflicting_channel_resolution() {
        let d=decide(&tax(),&candidates(&[("Electronic---Techno",0.4)]),Some(&evidence(&[("schranz","beatport",0.55),("techno","bandcamp",0.51)],None))).unwrap();
        let online=d.online.unwrap();
        assert_eq!(online.classes[0].source,"bandcamp");
        assert_eq!(online.classes[0].class_name,"Electronic---Techno");
        assert_eq!(d.verdict,Verdict::Confirmed);
    }
    #[test] fn adversarial_inputs_are_refused() {
        let t=tax();
        assert!(decide(&t,&candidates(&[("House",0.4)]),None).is_err());
        assert!(decide(&t,&candidates(&[("Electronic---House",f64::NAN)]),None).is_err());
        let bad=TrackEvidence{id:"1".into(),online_available:true,online:vec![OnlineTag{tag:"house".into(),source:"spotify".into(),score:0.5}],library:None,note:None};
        assert!(decide(&t,&candidates(&[("Electronic---House",0.4)]),Some(&bad)).is_err());
        let contradictory=TrackEvidence{id:"1".into(),online_available:false,online:vec![OnlineTag{tag:"house".into(),source:"bandcamp".into(),score:0.5}],library:None,note:None};
        assert!(decide(&t,&candidates(&[("Electronic---House",0.4)]),Some(&contradictory)).is_err());
        let empty_tag=TrackEvidence{id:"1".into(),online_available:true,online:vec![OnlineTag{tag:"  ".into(),source:"bandcamp".into(),score:0.5}],library:None,note:None};
        assert!(decide(&t,&candidates(&[("Electronic---House",0.4)]),Some(&empty_tag)).is_err());
    }
    #[test] fn resolved_conflict_becomes_limited_with_user_choice() {
        let t=tax();
        let d=decide(&t,&candidates(&[("Electronic---Techno",0.44)]),Some(&evidence(&[("deep house","bandcamp",0.9)],None))).unwrap();
        let r=resolve_conflict(&t,&d,"online").unwrap();
        assert_eq!(r.verdict,Verdict::Limited);assert!(r.resolved_by_human);
        assert_eq!(r.class_name.as_deref(),Some("Electronic---Deep House"));
        assert_eq!(r.basis,vec!["online","user_choice"]);
        assert!(r.conflict.is_some());
        assert!(resolve_conflict(&t,&d,"both").is_err());
        assert!(resolve_conflict(&t,&r,"model").is_err());
    }
    #[test] fn comment_block_is_idempotent_and_preserves_user_text() {
        let block=comment_block("Electronic---House",&["model".into(),"online".into()]);
        assert_eq!(block,"[MIXTAPE]style=Electronic---House; source=model+online[/MIXTAPE]");
        let user="我的现场录音，别删 记得再听";
        let once=apply_comment_block(user,&block);
        assert_eq!(once,format!("{user} {block}"));
        let twice=apply_comment_block(&once,&block);
        assert_eq!(twice,once);
        let newer=apply_comment_block(&once,&comment_block("Electronic---Techno",&["model".into()]));
        assert_eq!(newer,format!("{user} [MIXTAPE]style=Electronic---Techno; source=model[/MIXTAPE]"));
        assert_eq!(parse_comment_style(&newer).as_deref(),Some("Electronic---Techno"));
        assert!(parse_comment_style(user).is_none());
        assert_eq!(apply_comment_block("", &block),block);
        assert_eq!(apply_comment_block("用户 [MIXTAPE]broken", &block),"用户 [MIXTAPE]broken [MIXTAPE]style=Electronic---House; source=model+online[/MIXTAPE]");
    }
    #[test] fn write_plan_covers_genre_comment_and_mytag_with_human_protection() {
        let t=tax();
        let d=decide(&t,&candidates(&[("Electronic---House",0.5)]),Some(&evidence(&[],None))).unwrap();
        let existing=ExistingFields{genre:Some("老标签".into()),mytags:vec!["收藏".into()],comment:Some("用户原文".into())};
        assert_eq!(style_write_plan(&t,&d,"1",&existing,&WriteAcceptance{genre:false,mytag:false,comment:false},"t"),Err(PlanRefusal::NoFieldAccepted));
        let plan=style_write_plan(&t,&d,"1",&existing,&WriteAcceptance{genre:true,mytag:true,comment:true},"2026-10-14T00:00:00Z").unwrap();
        assert_eq!(plan.schema,WRITE_PLAN_SCHEMA);assert!(!plan.auto_write);assert!(plan.human_accepted);
        let genre=plan.changes.iter().find(|c|c.target=="djmdContent.Genre").unwrap();
        assert_eq!(genre.before.as_deref(),Some("老标签"));assert_eq!(genre.after,"Electronic---House");
        assert_eq!(genre.note.as_deref(),Some("existing_value_replaced_by_user_choice"));
        let comment=plan.changes.iter().find(|c|c.target=="djmdContent.Commnt").unwrap();
        assert_eq!(comment.after,"用户原文 [MIXTAPE]style=Electronic---House; source=model[/MIXTAPE]");
        let mytag=plan.mytag.unwrap();
        assert_eq!(mytag.after,vec!["收藏","Electronic---House"]);assert!(mytag.definition_required);
        assert_eq!(mytag.tables,vec!["djmdMyTag","djmdSongMyTag"]);
    }
    #[test] fn write_plan_refuses_conflicts_and_unknowns() {
        let t=tax();
        let conflict=decide(&t,&candidates(&[("Electronic---Techno",0.44)]),Some(&evidence(&[("deep house","bandcamp",0.9)],None))).unwrap();
        let accept=WriteAcceptance{genre:true,mytag:true,comment:true};
        assert_eq!(style_write_plan(&t,&conflict,"1",&ExistingFields::default(),&accept,"t"),Err(PlanRefusal::ConflictRequiresChoice));
        let resolved=resolve_conflict(&t,&conflict,"model").unwrap();
        assert!(style_write_plan(&t,&resolved,"1",&ExistingFields::default(),&accept,"t").is_ok());
        let unknown=decide(&t,&candidates(&[]),None).unwrap();
        assert_eq!(style_write_plan(&t,&unknown,"1",&ExistingFields::default(),&accept,"t"),Err(PlanRefusal::NoStyleDecision));
        assert_eq!(PlanRefusal::NoStyleDecision.as_str(),"no_style_decision");
    }
}
