// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Official Discogs-400 taxonomy: normalization, class matching, family merge and
//! the coarse display buckets. Class names come from the embedded `classes.json`
//! (`mixtape.style-prompts.v1`; source = the Discogs style taxonomy, class naming
//! per the MTG Discogs-400 EffNet dataset metadata). Only plain class-name strings
//! are used; no Essentia code, weights or resources are linked, bundled or copied.
//! Provenance and licensing: see `THIRD_PARTY_NOTICES.md`.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
pub const OFFICIAL_COUNT:usize=400;
pub const TAXONOMY_NAME:&str="Discogs-400";
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vocabulary{schema:String,source:String,taxonomy:String,classes:Vec<String>,prompt_template:String}
#[derive(Clone,Debug)]
pub struct ClassEntry{pub name:String,pub family:String,pub style:String}
#[derive(Debug)]
pub struct Taxonomy{entries:Vec<ClassEntry>,by_folded:BTreeMap<String,usize>,style_index:BTreeMap<String,Vec<usize>>,families:BTreeMap<String,String>,aliases:BTreeMap<String,usize>}
/// Online evidence tag (Bandcamp keyword, Discogs release style, Beatport genre,
/// already normalized) -> official Discogs-400 class. Entries marked `approx`
/// are deliberate approximations of DJ scene vocabulary onto the official
/// taxonomy; they are the only place where a non-identical mapping is allowed.
const ONLINE_ALIASES:&[(&str,&str)]=&[
    ("ukg","Electronic---UK Garage"),("uk garage","Electronic---UK Garage"),
    ("2-step","Electronic---UK Garage"),("2 step","Electronic---UK Garage"),("two-step","Electronic---UK Garage"),
    ("bassline","Electronic---Bassline"),("speed garage","Electronic---Speed Garage"),
    ("dubstep","Electronic---Dubstep"),("deep dubstep","Electronic---Dubstep"),("uk dubstep","Electronic---Dubstep"),
    ("303","Electronic---Acid"),("acid","Electronic---Acid"),("acid techno","Electronic---Acid"),
    ("acid house","Electronic---Acid House"),("ambient","Electronic---Ambient"),("dark ambient","Electronic---Dark Ambient"),
    ("breakbeat","Electronic---Breakbeat"),("breakbeats","Electronic---Breakbeat"),("breakcore","Electronic---Breakcore"),("breaks","Electronic---Breaks"),
    ("deep house","Electronic---Deep House"),("deep techno","Electronic---Deep Techno"),
    ("dnb","Electronic---Drum n Bass"),("drum and bass","Electronic---Drum n Bass"),("drum & bass","Electronic---Drum n Bass"),("drum n bass","Electronic---Drum n Bass"),
    ("dub techno","Electronic---Dub Techno"),("ebm","Electronic---EBM"),("electro","Electronic---Electro"),("electro acid","Electronic---Electro"),("electro house","Electronic---Electro House"),
    ("experimental","Electronic---Experimental"),("footwork","Electronic---Juke"),("gabber","Electronic---Gabber"),
    ("ghetto house","Electronic---Ghetto House"),("hard techno","Electronic---Hard Techno"),("hardcore","Electronic---Hardcore"),("hardcore techno","Electronic---Hardcore"),
    ("happy hardcore","Electronic---Happy Hardcore"),("hardstyle","Electronic---Hardstyle"),
    ("goa","Electronic---Goa Trance"),("goa trance","Electronic---Goa Trance"),("psytrance","Electronic---Psy-Trance"),("psy-trance","Electronic---Psy-Trance"),("psy trance","Electronic---Psy-Trance"),
    ("hard house","Electronic---Hard House"),("progressive house","Electronic---Progressive House"),("tech house","Electronic---Tech House"),
    ("hard trance","Electronic---Hard Trance"),("tech trance","Electronic---Tech Trance"),("progressive trance","Electronic---Progressive Trance"),
    ("house","Electronic---House"),("idm","Electronic---IDM"),("industrial","Electronic---Industrial"),("juke","Electronic---Juke"),("jungle","Electronic---Jungle"),("leftfield","Electronic---Leftfield"),
    ("minimal","Electronic---Minimal"),("minimal techno","Electronic---Minimal Techno"),("noise","Electronic---Noise"),("rhythmic noise","Electronic---Rhythmic Noise"),
    ("schranz","Electronic---Schranz"),("techno","Electronic---Techno"),("trance","Electronic---Trance"),("tribal","Electronic---Tribal"),
    ("synthwave","Electronic---Synthwave"),("vaporwave","Electronic---Vaporwave"),("trip hop","Electronic---Trip Hop"),("trip-hop","Electronic---Trip Hop"),("nu disco","Electronic---Nu-Disco"),("nu-disco","Electronic---Nu-Disco"),
    ("grime","Electronic---Grime"),("trap","Hip Hop---Trap"),
    ("dancehall","Reggae---Dancehall"),("reggaeton","Latin---Reggaeton"),
    ("disco","Funk / Soul---Disco"),("afrobeat","Funk / Soul---Afrobeat"),
    ("rnb","Funk / Soul---Rhythm & Blues"),("r&b","Funk / Soul---Rhythm & Blues"),("rhythm and blues","Funk / Soul---Rhythm & Blues"),("rhythm & blues","Funk / Soul---Rhythm & Blues"),
    // No faithful Discogs-400 target: "uk bass", "ghettotech", "amapiano", "phonk",
    // "drill", "dembow", "jersey club", "baile funk", "moombahton", "bass house".
    // Those tags stay unmatched instead of being guessed into a class.
];
/// Tags that carry no style information (legacy Bandcamp filter table, kept as
/// the reference filter for every online source).
pub const GENERIC_TAGS:&[&str]=&["all","artist","bandcamp","digital","download","eindhoven","electronic music","label","music","records","underground","vinyl"];
/// The 13 coarse display buckets (legacy DJ display layer; never a decision
/// layer). Ported in order from the historical `coarse_style_map.py` rules.
const COARSE_RULES:&[(&[&str],&str)]=&[
    (&["speed garage","uk garage","garage house","garage / bassline","garage/bassline","bassline","2-step","2step","uk funky"],"UK Garage / Bassline"),
    (&["deep dubstep","dubstep","grime","halftime","half-time","dub","140"],"UK Dub"),
    (&["drum n bass","drum & bass","drum and bass","jungle","dnb","d&b","liquid"],"Drum & Bass / Jungle"),
    (&["breakbeat","breaks","juke","footwork","big beat","electro house","electro"],"Breaks / Electro"),
    (&["hard techno","deep techno","minimal","acid","techno"],"Techno"),
    (&["hard house","tech house","deep house","progressive house","euro house","house"],"House"),
    (&["psy-trance","psytrance","goa","hard trance","tech trance","progressive trance","trance"],"Trance"),
    (&["power electronics","hardcore","hardstyle","industrial","gabber","terror"],"Hardcore / Hardstyle"),
    (&["experimental","noise","sound art","ambient","downtempo","drone","musique concrete"],"Experimental / Ambient"),
    (&["trap","hip hop","hip-hop","gangsta","pop rap","cloud rap","thug rap","conscious","rnb","r&b","drill","rap","boom bap"],"Hip Hop / R&B"),
    (&["amapiano","afro","tribal","dancehall","latin","baile","world","samba","cumbia"],"World / Afro / Latin"),
    (&["disco","funk","soul","boogie"],"Disco / Funk / Soul"),
    (&["dance-pop","dance pop","synth-pop","synthpop","k-pop","ballad","indie rock","pop","rock","metal"],"Pop / Rock"),
    (&["bass","jersey","ghettotech","broken beat","swung club","percussive club","bleep","bmore","garage"],"UK Dub"),
    (&["reggae","ragga","soca","reggaeton","guaracha","mambo","merengue","bhangra","african","hindustani","mariachi","cumbia","samba","latin"],"World / Afro / Latin"),
    (&["ebm","schranz","hands up","jumpstyle","breakcore","crust","punk","ghetto","industrial","terror"],"Hardcore / Hardstyle"),
    (&["italodance","eurodance","europop","hi-nrg","disco"],"Pop / Rock"),
    (&["synthwave","vaporwave","chillwave","chiptune","idm","abstract","trip hop","trip-hop","new age","leftfield","modern","classical","baroque","opera","soundtrack","easy listening","spoken word","comedy","fusion","punch","deep tech","instrumental","vocal"],"Experimental / Ambient"),
];
pub const COARSE_DEFAULT:&str="其它";
fn unescape_basic(raw:&str)->String {
    raw.replace("&amp;","&").replace("&quot;","\"").replace("&#39;","'").replace("&lt;","<").replace("&gt;",">").replace('\u{feff}'," ")
}
/// Case-folded, punctuation-flattened key (same contract as the historical
/// `style_external_evidence.py` `norm()`): unicode dashes become `-`, only
/// `[a-z0-9&+./ -]` survives, whitespace collapses.
pub fn normalize(raw:&str)->String {
    let mut mapped=String::with_capacity(raw.len());
    for ch in unescape_basic(raw).chars() {
        for c in ch.to_lowercase() {
            if ('\u{2010}'..='\u{2015}').contains(&c) {mapped.push('-')}
            else if c.is_ascii_alphanumeric()||matches!(c,'&'|'+'|'.'|'/'|'-') {mapped.push(c)}
            else {mapped.push(' ')}
        }
    }
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}
/// Equivalence fold: `&` -> `and`, standalone `n` -> `and`, so
/// `Drum n Bass` == `Drum & Bass` == `Drum and Bass`.
pub fn fold(raw:&str)->String {
    let replaced=normalize(raw).replace('&'," and ");
    replaced.split_whitespace().map(|w|if w=="n" {"and"}else{w}).collect::<Vec<_>>().join(" ")
}
impl Taxonomy {
    /// The embedded official vocabulary. Parsing validates the fixed shape.
    pub fn official()->Result<Taxonomy> {Self::parse(include_str!("../classes.json"))}
    pub fn parse(raw:&str)->Result<Taxonomy> {
        let v:Vocabulary=serde_json::from_str(raw)?;
        ensure!(v.schema=="mixtape.style-prompts.v1","vocabulary_schema");
        ensure!(v.taxonomy==TAXONOMY_NAME && v.source.contains("Discogs") && !v.source.to_lowercase().contains("authored") && v.prompt_template.contains("{style}"),"vocabulary_source");
        ensure!(v.classes.len()==OFFICIAL_COUNT,"vocabulary_count");
        let mut by_folded=BTreeMap::new();let mut style_index:BTreeMap<String,Vec<usize>>=BTreeMap::new();
        let mut families:BTreeMap<String,String>=BTreeMap::new();let mut entries=Vec::with_capacity(v.classes.len());
        for (i,name) in v.classes.iter().enumerate() {
            let (family,style)=name.split_once("---").context("class_separator")?;
            ensure!(!family.is_empty() && !style.trim().is_empty() && !style.contains("---"),"class_shape");
            let family=family.trim().to_string();let style=style.trim().to_string();
            ensure!(by_folded.insert(fold(name),i).is_none(),"duplicate_class");
            style_index.entry(fold(&style)).or_default().push(i);
            families.insert(fold(&family),family.clone());
            entries.push(ClassEntry{name:name.clone(),family,style});
        }
        let mut aliases=BTreeMap::new();
        for (key,target) in ONLINE_ALIASES {
            let index=*by_folded.get(&fold(target)).context("alias_target")?;
            // Folded keys may coincide (e.g. `drum n bass` == `drum & bass`);
            // that is only allowed when they point at the same official class.
            match aliases.get(&fold(key)) {Some(&previous)=>ensure!(previous==index,"conflicting_alias"),None=>{aliases.insert(fold(key),index);}}
        }
        Ok(Taxonomy{entries,by_folded,style_index,families,aliases})
    }
    pub fn classes(&self)->&[ClassEntry] {&self.entries}
    pub fn names(&self)->Vec<&str> {self.entries.iter().map(|c|c.name.as_str()).collect()}
    pub fn families(&self)->Vec<(&str,usize)> {
        let mut counts:BTreeMap<&str,usize>=BTreeMap::new();
        for c in &self.entries {*counts.entry(c.family.as_str()).or_default()+=1;}
        counts.into_iter().collect()
    }
    /// Exact or folded match on a full `族系---风格` name.
    pub fn find(&self,name:&str)->Option<&ClassEntry> {self.by_folded.get(&fold(name)).map(|i|&self.entries[*i])}
    pub fn family_of(&self,name:&str)->Option<&str> {self.find(name).map(|c|c.family.as_str())}
    /// Normalized match for arbitrary evidence text: full name, `族系---风格`,
    /// alias table, then an unambiguous bare style. Ambiguous bare styles
    /// (for example `Hardcore`, which exists in both Electronic and Rock)
    /// stay unmatched unless the alias table pins them.
    pub fn match_any(&self,raw:&str)->Option<&ClassEntry> {
        let folded=fold(raw);
        if folded.is_empty() {return None;}
        if let Some(&i)=self.by_folded.get(&folded) {return Some(&self.entries[i]);}
        if let Some((family,style))=raw.split_once("---") {
            if let Some(&i)=self.by_folded.get(&format!("{}---{}",fold(family),fold(style))) {return Some(&self.entries[i]);}
        }
        if let Some(&i)=self.aliases.get(&folded) {return Some(&self.entries[i]);}
        if let Some(indices)=self.style_index.get(&folded) {
            if indices.len()==1 {return Some(&self.entries[indices[0]]);}
        }
        None
    }
    /// True when the text carries no classifiable style (empty, purely generic,
    /// or a bare family name such as `Electronic`).
    pub fn is_uninformative(&self,raw:&str)->bool {
        let folded=fold(raw);
        folded.is_empty() || GENERIC_TAGS.contains(&normalize(raw).as_str()) || self.families.contains_key(&folded)
    }
}
/// Family merge (族系归并) of a class set: the family with a strict majority of
/// the classifiable votes, with its share. `None` when the set is empty or no
/// family holds a strict majority (mixed).
pub fn merge_family(classes:&[&str])->Option<(String,f64)> {
    let mut counts:BTreeMap<&str,usize>=BTreeMap::new();
    for name in classes {
        let family=name.split_once("---").map(|(f,_)|f.trim())?;
        *counts.entry(family).or_default()+=1;
    }
    let total:usize=counts.values().sum();
    if total==0 {return None;}
    let (family,count)=counts.iter().max_by_key(|(f,c)|(**c,*f))?;
    if *count*2>total {Some(((*family).to_string(),*count as f64/total as f64))} else {None}
}
/// The coarse display bucket for a class name or style text (display only).
/// Style text is matched first; when it has no rule, the family text is tried
/// (an addition for the official taxonomy, so `Latin---Salsa` still lands in
/// the DJ-facing `World / Afro / Latin` bucket).
pub fn coarse_display(class_or_style:&str)->&'static str {
    let (family,style)=match class_or_style.split_once("---") {Some((f,s))=>(Some(f),s),None=>(None,class_or_style)};
    if let Some(bucket)=coarse_hit(&normalize(style)) {return bucket;}
    if let Some(family)=family {if let Some(bucket)=coarse_hit(&normalize(family)) {return bucket;}}
    COARSE_DEFAULT
}
fn coarse_hit(text:&str)->Option<&'static str> {
    if text.is_empty() {return None;}
    for (keys,bucket) in COARSE_RULES {for key in *keys {if text.contains(key) {return Some(bucket);}}}
    None
}
/// UI default: the official vocabulary always carries all 400 classes; the
/// default view shows the Electronic family plus whichever family matched.
pub fn default_visible(family:&str)->bool {family=="Electronic"}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn official_vocabulary_is_the_full_discogs400() {
        let t=Taxonomy::official().unwrap();
        assert_eq!(t.classes().len(),OFFICIAL_COUNT);
        assert_eq!(t.find("Electronic---House").unwrap().family,"Electronic");
        assert_eq!(t.find("electronic---house").unwrap().style,"House");
        let families=t.families();
        assert_eq!(families.len(),15);
        let count=|f:&str|families.iter().find(|(n,_)|*n==f).map(|(_,c)|*c).unwrap();
        assert_eq!(count("Electronic"),106);assert_eq!(count("Rock"),91);assert_eq!(count("Latin"),35);
        assert_eq!(count("Hip Hop"),26);assert_eq!(count("Jazz"),25);assert_eq!(count("Pop"),16);assert_eq!(count("Blues"),12);assert_eq!(count("Reggae"),11);
        let names=t.names();assert_eq!(names.iter().collect::<std::collections::BTreeSet<_>>().len(),OFFICIAL_COUNT);
        assert!(names.iter().all(|n|n.contains("---")));
    }
    #[test] fn authored_vocabulary_and_wrong_sources_are_refused() {
        let mut v:serde_json::Value=serde_json::from_str(include_str!("../classes.json")).unwrap();
        v["source"]=serde_json::Value::String("坏DJ工具箱-authored DJ vocabulary".into());
        assert!(Taxonomy::parse(&v.to_string()).is_err());
        let mut v:serde_json::Value=serde_json::from_str(include_str!("../classes.json")).unwrap();
        v["classes"].as_array_mut().unwrap().pop();
        assert!(Taxonomy::parse(&v.to_string()).is_err());
    }
    #[test] fn normalization_matches_the_legacy_contract() {
        assert_eq!(normalize("  Deep   House "),"deep house");
        assert_eq!(normalize("R&B"),"r&b");
        assert_eq!(normalize("Drum\u{2010}Bass"),"drum-bass");
        assert_eq!(fold("Drum & Bass"),"drum and bass");
        assert_eq!(fold("Drum n Bass"),"drum and bass");
        assert_eq!(fold("DnB"),"dnb");
    }
    #[test] fn matching_covers_names_aliases_and_ambiguous_styles() {
        let t=Taxonomy::official().unwrap();
        assert_eq!(t.match_any("Drum & Bass").unwrap().name,"Electronic---Drum n Bass");
        assert_eq!(t.match_any("dnb").unwrap().name,"Electronic---Drum n Bass");
        assert_eq!(t.match_any("UKG").unwrap().name,"Electronic---UK Garage");
        assert_eq!(t.match_any("deep house").unwrap().name,"Electronic---Deep House");
        assert_eq!(t.match_any("Hip Hop---Trap").unwrap().name,"Hip Hop---Trap");
        assert_eq!(t.match_any("techno").unwrap().name,"Electronic---Techno");
        assert_eq!(t.match_any("Salsa").unwrap().name,"Latin---Salsa");
        assert!(t.match_any("hardcore").is_some());
        assert!(t.match_any("Hardcore").unwrap().name.starts_with("Electronic---"));
        assert!(t.match_any("ammmmmmapiano").is_none());
        assert!(t.match_any("disco").unwrap().name=="Funk / Soul---Disco");
        assert!(t.match_any("no such style").is_none());
    }
    #[test] fn every_alias_target_is_an_official_class() {
        let t=Taxonomy::official().unwrap();
        for (key,target) in ONLINE_ALIASES {
            assert!(t.find(target).is_some(),"{key} -> {target}");
            assert_eq!(fold(target),fold(&t.find(target).unwrap().name));
        }
        assert!(ONLINE_ALIASES.iter().all(|(k,_)|!fold(k).is_empty()));
    }
    #[test] fn uninformative_text_is_classified_as_such() {
        let t=Taxonomy::official().unwrap();
        for raw in ["","   ","music","Bandcamp","vinyl","electronic","Electronic music"] {
            assert!(t.is_uninformative(raw),"{raw}");
        }
        assert!(!t.is_uninformative("house"));
    }
    #[test] fn family_merge_needs_a_strict_majority() {
        assert_eq!(merge_family(&["Electronic---House","Electronic---Techno","Electronic---Trance"]).unwrap().0,"Electronic");
        assert!(merge_family(&["Electronic---House","Rock---Punk"]).is_none());
        assert!(merge_family(&[]).is_none());
        assert_eq!(merge_family(&["Latin---Salsa"]).unwrap().1,1.0);
    }
    #[test] fn coarse_display_is_a_display_layer_only() {
        assert_eq!(coarse_display("Electronic---House"),"House");
        assert_eq!(coarse_display("Electronic---Tech House"),"House");
        assert_eq!(coarse_display("Electronic---Drum n Bass"),"Drum & Bass / Jungle");
        assert_eq!(coarse_display("Electronic---Techno"),"Techno");
        assert_eq!(coarse_display("Latin---Salsa"),"World / Afro / Latin");
        assert_eq!(coarse_display("Jazz---Bebop"),COARSE_DEFAULT);
        let t=Taxonomy::official().unwrap();
        let mapped=t.classes().iter().filter(|c|coarse_display(&c.name)!=COARSE_DEFAULT).count();
        assert!(mapped>=300,"coarse coverage regressed: {mapped}");
    }
    #[test] fn default_view_is_electronic_plus_matches() {
        assert!(default_visible("Electronic"));
        assert!(!default_visible("Rock"));
    }
}
