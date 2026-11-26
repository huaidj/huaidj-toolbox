// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Offline, hash-bound style suggestions; no recording-source inference or DB writer.
//! Official Discogs-400 vocabulary (`taxonomy`) and the pure three-source
//! decision core (`decision`: model + online + existing library) live here.
pub mod decision;
pub mod taxonomy;
use anyhow::{ensure, Context, Result};
use huaidj_audio_prepare::ReadOnlyFile;
use ort::{session::Session, value::Tensor};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs::OpenOptions, io::{Read, Write}, path::{Path, PathBuf}, process::{Command, Stdio}, sync::atomic::{AtomicBool, Ordering}};
const SAMPLES: usize=480000;
const FRAMES: usize=1001;
const BANDS: usize=64;
const DIMS: usize=512;
const REVISION: &str="a0b4534a14f58e20944452dff00a22a06ce629d1";
pub const MODEL_SHA: &str="db3d1336ad0173765fd8efbe281511c3f004f5f39d3427a71491a944f9389b0e";
/// Official Discogs-400 prompt vectors (400 classes), exported 2026-10-14 from
/// the same fixed LAION checkpoint. Supersedes the 71-class authored-vocabulary
/// vectors a5a8839b4781d8607641b1329c13f32493ce818db30f60a5adee3485a30c862e
/// (5981247 bytes re-export, deterministic ONNX reproduced MODEL_SHA unchanged).
/// Approval path and old/new hash table: findings/Q8-classification-official.md.
pub const VECTORS_SHA: &str="833e416e25e1af339d8bfc85797496547036fe8adb40055c0c24fe4b53b87a4d";
pub const RUNTIME_SHA: &str="c7151fd9844ad7c7d18525f1177e9ef62d91e4a6ac3583d0be700554a2b2b1d6";
pub const FFMPEG_SHA: &str="05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740";
#[derive(Deserialize,Serialize,Clone)]
#[serde(deny_unknown_fields)]
pub struct Fact {pub path:PathBuf,pub sha256:String,pub bytes:u64}
#[derive(Deserialize,Serialize,Clone)]
#[serde(deny_unknown_fields)]
pub struct Assets {pub model:Fact,pub vectors:Fact,pub runtime:Fact,pub ffmpeg:Fact}
#[derive(Deserialize,Serialize,Clone)]
#[serde(deny_unknown_fields)]
pub struct Input {pub id:String,pub uuid:String,pub path:PathBuf}
#[derive(Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {pub schema:String,pub assets:Assets,pub inputs:Vec<Input>,pub cache:PathBuf}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vectors {schema:String,classes:Vec<String>,prompts:Vec<String>,source_model_revision:String,vectors:Vec<Vec<f32>>,scores_are_calibrated_probabilities:bool}
/// Runtime gate: the prompt-vector vocabulary must be exactly the embedded
/// official Discogs-400 list (no authored subset, no extra invented names).
fn ensure_official_vocabulary(tax:&taxonomy::Taxonomy,labels:&Vectors)->Result<()> {
    let mut want:Vec<String>=tax.names().into_iter().map(str::to_owned).collect();want.sort();
    let mut have=labels.classes.clone();have.sort();
    ensure!(have==want && labels.classes.len()==labels.vectors.len() && labels.prompts.len()==labels.classes.len(),"vectors_vocabulary_not_official");Ok(())
}
fn no_links(p:&Path)->Result<()> {
    huaidj_identity_cover::source_index::local_absolute(p).map_err(anyhow::Error::msg)?;
    huaidj_identity_cover::source_index::no_links(p).map_err(anyhow::Error::msg)
}
fn pin(f:&Fact,sha:&str,limit:u64)->Result<ReadOnlyFile> {
    ensure!(f.sha256==sha && f.bytes<=limit,"unapproved_asset");
    let p=ReadOnlyFile::open(&f.path).map_err(anyhow::Error::msg)?;
    ensure!(p.fact()["sha256"]==f.sha256 && p.fact()["bytes"]==f.bytes,"asset_changed");Ok(p)
}

fn hz_mel(hz:f64)->f64 { if hz<1000. {hz/(200./3.)} else {15.+(hz/1000.).ln()/(6.4_f64.ln()/27.)} }
fn mel_hz(m:f64)->f64 { if m<15. {m*(200./3.)} else {1000.*((m-15.)*(6.4_f64.ln()/27.)).exp()} }
// Mathematical Slaney filters, periodic Hann, center-reflected STFT. The
// numerical contract follows Transformers 4.48.3 CLAP (Apache-2.0); no weights
// are manufactured, embedded in this source, or inferred from the MAEST model.
fn filters()->Vec<f64> {
    let lo=hz_mel(50.);let hi=hz_mel(14000.);
    let hz:Vec<_>=(0..BANDS+2).map(|i|mel_hz(lo+(hi-lo)*i as f64/(BANDS+1) as f64)).collect();
    let mut out=vec![0.;BANDS*513];
    for b in 0..BANDS {for k in 0..513 {
        let f=k as f64*48000./1024.;
        let v=((f-hz[b])/(hz[b+1]-hz[b])).min((hz[b+2]-f)/(hz[b+2]-hz[b+1])).max(0.);
        out[b*513+k]=v*2./(hz[b+2]-hz[b]);
    }}out
}
fn reflect(mut i:isize,n:usize)->usize {
    while i<0 || i>=n as isize {if i<0 {i=-i;} if i>=n as isize {i=2*n as isize-2-i;} } i as usize
}
fn features(x:&[f32])->Result<Vec<f32>> {
    ensure!(!x.is_empty() && x.len()<=SAMPLES && x.iter().all(|v|v.is_finite()),"waveform_size_or_values");
    // HF repeatpad repeats an integral number of times, then pads the remainder
    // with zero. Fixed ten-second decoded windows require no random crop.
    let repeated=x.len()*(SAMPLES/x.len());
    let samples:Vec<f64>=(0..SAMPLES).map(|i| if i<repeated {x[i%x.len()] as f64} else {0.}).collect();
    let f=filters();let window:Vec<_>=(0..1024).map(|i|0.5-0.5*(2.*std::f64::consts::PI*i as f64/1024.).cos()).collect();
    let mut planner=FftPlanner::<f64>::new();let fft=planner.plan_fft_forward(1024);
    let mut output=Vec::with_capacity(FRAMES*BANDS);let mut input=vec![Complex::new(0.,0.);1024];
    let mut power=[0.;513];
    for frame in 0..FRAMES {
        for i in 0..1024 {input[i]=Complex::new(samples[reflect((frame*480+i) as isize-512,SAMPLES)]*window[i],0.);}
        fft.process(&mut input);
        for k in 0..513 {
            // HF stores complex64 FFT coefficients before taking float64 power.
            let re=input[k].re as f32 as f64;let im=input[k].im as f32 as f64;power[k]=re*re+im*im;
        }
        for b in 0..BANDS {
            let energy:f64=(0..513).map(|k|f[b*513+k]*power[k]).sum();
            output.push((10.*energy.max(1e-10).log10()) as f32);
        }
    }
    ensure!(output.len()==FRAMES*BANDS && output.iter().all(|v|v.is_finite()),"features_invalid");Ok(output)
}
fn normalize(x:&mut[f32])->Result<()> {
    ensure!(x.len()==DIMS && x.iter().all(|v|v.is_finite()),"embedding_shape_or_values");
    let norm=x.iter().map(|v|(*v as f64).powi(2)).sum::<f64>().sqrt();
    ensure!(norm>1e-10,"embedding_zero_norm");for v in x { *v=(*v as f64/norm) as f32; }Ok(())
}
fn decode(ffmpeg:&Path,audio:&Path,start:u32)->Result<Vec<f32>> {
    let mut command=Command::new(ffmpeg);
    command.args(["-nostdin","-v","error","-ss",&start.to_string(),"-i"]).arg(audio).args(["-t","10","-ac","1","-ar","48000","-f","f32le","pipe:1"]);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)] {use std::os::windows::process::CommandExt;command.creation_flags(0x08000000);}
    let mut child=command.spawn()?;let mut out=child.stdout.take().context("decoder_stdout")?;let mut err=child.stderr.take().context("decoder_stderr")?;
    let stdout=std::thread::spawn(move ||->std::io::Result<Vec<u8>> { let mut v=vec![];out.by_ref().take((SAMPLES*4+1) as u64).read_to_end(&mut v)?;std::io::copy(&mut out,&mut std::io::sink())?;Ok(v) });
    let stderr=std::thread::spawn(move ||->std::io::Result<Vec<u8>> { let mut v=vec![];err.by_ref().take(65537).read_to_end(&mut v)?;std::io::copy(&mut err,&mut std::io::sink())?;Ok(v) });
    let deadline=std::time::Instant::now()+std::time::Duration::from_secs(60);
    let status=loop {
        if let Some(s)=child.try_wait()? {break s;}
        if std::time::Instant::now()>deadline {child.kill()?;child.wait()?;let _=stdout.join();let _=stderr.join();anyhow::bail!("decoder_timeout");}
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let bytes=stdout.join().map_err(|_|anyhow::anyhow!("decoder_read_thread"))??;
    let err=stderr.join().map_err(|_|anyhow::anyhow!("decoder_error_thread"))??;
    ensure!(status.success() && !bytes.is_empty() && bytes.len()<=SAMPLES*4 && bytes.len()%4==0 && err.len()<=65536,"decoder_failed_or_bounds");
    let x:Vec<_>=bytes.chunks_exact(4).map(|b|f32::from_le_bytes(b.try_into().unwrap())).collect();
    ensure!(x.iter().all(|v|v.is_finite()),"decoder_nonfinite");Ok(x)
}
fn save_new(path:&Path,v:&Value)->Result<()> {
    no_links(path.parent().context("output_parent")?)?;
    let mut f=OpenOptions::new().write(true).create_new(true).open(path)?;f.write_all(&serde_json::to_vec_pretty(v)?)?;f.sync_all()?;Ok(())
}

#[derive(Deserialize,Serialize,Clone)]
#[serde(deny_unknown_fields)]
pub struct Candidate {pub class_name:String,pub cosine_similarity:f64}
#[derive(Deserialize,Serialize,Clone)]
#[serde(deny_unknown_fields)]
struct Cached {schema:String,binding:String,audio_sha256:String,audio_bytes:u64,candidates:Vec<Candidate>,segments:Vec<u32>}
fn validate_cached(value:&Cached,binding:&str,audio:&Value,classes:&[String])->Result<()> {
    ensure!(value.schema=="mixtape.style-cache.v1" && value.binding==binding && value.audio_sha256==audio["sha256"] && value.audio_bytes==audio["bytes"],"cache_binding");
    ensure!(!value.candidates.is_empty() && value.candidates.len()<=5 && !value.segments.is_empty() && value.segments.len()<=3,"cache_shape");
    let mut unique=std::collections::BTreeSet::new();
    for c in &value.candidates {ensure!(classes.contains(&c.class_name) && unique.insert(&c.class_name) && c.cosine_similarity.is_finite() && (-1.00001..=1.00001).contains(&c.cosine_similarity),"cache_candidates");}
    ensure!(value.segments[0]==0 && value.segments.iter().all(|s|[0,20,45].contains(s)),"cache_segments");Ok(())
}
fn cached(cache:&Path,key:&str,binding:&str,audio:&Value,classes:&[String])->Result<Option<Cached>> {
    let directory=cache.join(key);
    if !directory.exists() {return Ok(None);}
    no_links(&directory)?;
    let mut names:Vec<_>=std::fs::read_dir(&directory)?.filter_map(|p|p.ok().map(|p|p.path())).filter(|p|p.file_name().is_some_and(|n|n.to_string_lossy().starts_with("generation-") && n.to_string_lossy().ends_with(".json"))).collect();
    names.sort();
    // Immutable generations; a damaged latest entry never becomes trusted.
    for p in names.iter().rev().take(8) {
        let found=(||->Result<Cached>{let pin=ReadOnlyFile::open(p).map_err(anyhow::Error::msg)?;let raw=pin.raw_limit(65536).map_err(anyhow::Error::msg)?;let value:Cached=serde_json::from_slice(&raw)?;validate_cached(&value,binding,audio,classes)?;pin.check().map_err(anyhow::Error::msg)?;Ok(value)})();
        if let Ok(value)=found {return Ok(Some(value));}
    }Ok(None)
}
fn session(assets:&Assets)->Result<Session> {
    ort::init_from(assets.runtime.path.to_string_lossy()).with_name("HuaiDJStyle").commit()?;
    let s=Session::builder()?.with_intra_threads(4)?.with_inter_threads(1)?.commit_from_file(&assets.model.path)?;
    ensure!(s.inputs.len()==1 && s.inputs[0].name=="input_features" && s.outputs.len()==1 && s.outputs[0].name=="audio_embedding","onnx_interface");Ok(s)
}
pub fn analyze(req:&Request,cancel:&AtomicBool,emit:&dyn Fn(Value))->Result<Value> {analyze_with_evidence(req,None,cancel,emit)}
/// Bind and validate an optional `mixtape.style-evidence.v1` document (online
/// source B + existing-library source C). Local, read-only, bounded, hash-pinned
/// by caller-visible fact; unknown or out-of-scope identities are refused.
pub fn load_evidence(path:&Path)->Result<(ReadOnlyFile,decision::Evidence)> {
    no_links(path)?;
    let pin=ReadOnlyFile::open(path).map_err(anyhow::Error::msg)?;
    let value:decision::Evidence=serde_json::from_slice(&pin.raw_limit(4*1024*1024).map_err(anyhow::Error::msg)?)?;
    ensure!(value.schema==decision::EVIDENCE_SCHEMA && !value.tracks.is_empty() && value.tracks.len()<=100000,"evidence_contract");
    let mut ids=std::collections::BTreeSet::new();
    for track in &value.tracks {ensure!(!track.id.is_empty() && ids.insert(&track.id),"evidence_identity_or_duplicate");}
    pin.check().map_err(anyhow::Error::msg)?;
    Ok((pin,value))
}
pub fn analyze_with_evidence(req:&Request,evidence:Option<&decision::Evidence>,cancel:&AtomicBool,emit:&dyn Fn(Value))->Result<Value> {
    ensure!(req.schema=="mixtape.style-request.v1" && (1..=100000).contains(&req.inputs.len()),"request_scope");
    let mut ids=std::collections::BTreeSet::new();
    for input in &req.inputs {ensure!(!input.id.is_empty() && !input.uuid.is_empty() && ids.insert(&input.id),"input_identity_or_duplicate");}
    if let Some(evidence)=evidence {for track in &evidence.tracks {ensure!(ids.contains(&track.id),"evidence_out_of_scope");}}
    no_links(&req.cache)?;
    let tax=taxonomy::Taxonomy::official()?;
    let model=pin(&req.assets.model,MODEL_SHA,512*1024*1024)?;
    let vectors=pin(&req.assets.vectors,VECTORS_SHA,16*1024*1024)?;
    let runtime=pin(&req.assets.runtime,RUNTIME_SHA,64*1024*1024)?;
    let ffmpeg=pin(&req.assets.ffmpeg,FFMPEG_SHA,256*1024*1024)?;
    let labels:Vectors=serde_json::from_slice(&vectors.raw_limit(16*1024*1024).map_err(anyhow::Error::msg)?)?;
    ensure!(labels.schema=="mixtape.clap-text-vectors.v1" && labels.source_model_revision==REVISION && !labels.scores_are_calibrated_probabilities,"vectors_contract");
    ensure_official_vocabulary(&tax,&labels)?;
    for v in &labels.vectors {ensure!(v.len()==DIMS && v.iter().all(|x|x.is_finite()),"vectors_shape_or_values");let n=v.iter().map(|x|(*x as f64).powi(2)).sum::<f64>().sqrt();ensure!((n-1.).abs()<0.001,"vector_normalization");}
    let binding=format!("{:x}",Sha256::digest(format!("clap-music-48k-deterministic-v1:{MODEL_SHA}:{VECTORS_SHA}:{RUNTIME_SHA}:{FFMPEG_SHA}")));
    let mut engine=None;let mut items=vec![];let mut hits=0usize;let mut decoded=0usize;
    for (n,input) in req.inputs.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {break;}
        emit(json!({"phase":"classifying","message":format!("正在整理风格：{} / {} 首",n+1,req.inputs.len()),"processed":n,"total":req.inputs.len(),"cache_hits":hits}));
        let track_evidence=evidence.and_then(|e|e.tracks.iter().find(|t|t.id==input.id));
        let result=(||->Result<(Value,bool)> {
            ensure!(std::fs::metadata(&input.path)?.len()<=8*1024*1024*1024,"audio_size_limit");
            let audio=ReadOnlyFile::open(&input.path).map_err(anyhow::Error::msg)?;let af=audio.fact();
            let key=format!("{:x}",Sha256::digest(format!("{binding}:{}",af["sha256"])));
            let (value,hit)=if let Some(value)=cached(&req.cache,&key,&binding,&af,&labels.classes)? {(value,true)}else {
                let mut embeddings=vec![];let mut starts=vec![];
                for start in [0,20,45] {
                    ensure!(!cancel.load(Ordering::SeqCst),"cancelled");
                    let waveform=match decode(&req.assets.ffmpeg.path,&input.path,start) {Ok(x)=>x,Err(e) if start>0 && !embeddings.is_empty()=>{let _=e;continue;},Err(e)=>return Err(e)};
                    let feature=features(&waveform)?;
                    if engine.is_none() {engine=Some(session(&req.assets)?);}
                    let tensor=Tensor::from_array(([1usize,1,FRAMES,BANDS],feature))?;
                    let out=engine.as_mut().unwrap().run(ort::inputs![tensor])?;
                    let (shape,data)=out["audio_embedding"].try_extract_tensor::<f32>()?;
                    ensure!(shape.len()==2 && shape[0]==1 && shape[1]==DIMS as i64 && data.len()==DIMS && data.iter().all(|v|v.is_finite()),"model_output");
                    embeddings.push(data.to_vec());starts.push(start);decoded+=1;
                }
                let mut mean=vec![0f32;DIMS];
                for embedding in &embeddings {for (a,b) in mean.iter_mut().zip(embedding) {*a+=*b/embeddings.len() as f32;}}
                normalize(&mut mean)?;
                let scores:Vec<f64>=labels.vectors.iter().map(|v|v.iter().zip(&mean).map(|(a,b)|*a as f64 * *b as f64).sum()).collect();
                let mut order:Vec<_>=(0..scores.len()).collect();order.sort_by(|a,b|scores[*b].total_cmp(&scores[*a]).then(a.cmp(b)));
                let candidates=order.into_iter().take(5).map(|i|Candidate{class_name:labels.classes[i].clone(),cosine_similarity:scores[i]}).collect();
                let value=Cached{schema:"mixtape.style-cache.v1".into(),binding:binding.clone(),audio_sha256:af["sha256"].as_str().context("audio_sha")?.into(),audio_bytes:af["bytes"].as_u64().context("audio_bytes")?,candidates,segments:starts};
                validate_cached(&value,&binding,&af,&labels.classes)?;
                audio.check().map_err(anyhow::Error::msg)?;
                let directory=req.cache.join(&key);std::fs::create_dir_all(&directory)?;no_links(&directory)?;
                let name=format!("generation-{:020}-{}.json",std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos(),std::process::id());
                save_new(&directory.join(name),&serde_json::to_value(&value)?)?;(value,false)
            };
            audio.check().map_err(anyhow::Error::msg)?;
            let verdict=decision::decide(&tax,&value.candidates,track_evidence)?;
            Ok((json!({"id":input.id,"uuid":input.uuid,"path":input.path,"audio":af,"state":"suggested","candidates":value.candidates,"segment_starts":value.segments,"cache_hit":hit,"decision":verdict,"source_confidence":"unknown","release_verified":false,"review_required":true}),hit))
        })();
        match result {Ok((row,hit))=>{if hit {hits+=1;}items.push(row);},Err(e)=>items.push(json!({"id":input.id,"uuid":input.uuid,"path":input.path,"state":"held","reason":e.to_string(),"decision":serde_json::to_value(decision::Decision::no_result("audio_held_or_model_failed")).unwrap_or(Value::Null),"source_confidence":"unknown","release_verified":false,"review_required":true}))}
        if cancel.load(Ordering::SeqCst) {break;}
    }
    for p in [model,vectors,runtime,ffmpeg] {p.check().map_err(anyhow::Error::msg)?;}
    let held=items.iter().filter(|v|v["state"]=="held").count();
    let verdict_count=|name:&str|items.iter().filter(|v|v["decision"]["verdict"]==name).count();
    let decisions=json!({"confirmed":verdict_count("confirmed"),"limited":verdict_count("limited"),"conflict":verdict_count("conflict"),"unknown":verdict_count("unknown")});
    Ok(json!({"schema":"mixtape.style-analysis.v1","status":if cancel.load(Ordering::SeqCst){"cancelled"}else if held>0{"partial"}else{"completed"},"items":items,"selected_count":req.inputs.len(),"processed_count":items.len(),"held_count":held,"remaining_count":req.inputs.len()-items.len(),"cache_hits":hits,"decoded_segments":decoded,"model_session_loaded":engine.is_some(),"asset_binding":binding,"model_revision":REVISION,"model_assets":req.assets,"scores_are_calibrated_probabilities":false,"source_confidence":"unknown","decision_schema":decision::DECISION_SCHEMA,"decision_counts":decisions,"taxonomy":taxonomy::TAXONOMY_NAME,"taxonomy_classes":taxonomy::OFFICIAL_COUNT,"online_sources":decision::ONLINE_SOURCES,"evidence_supplied":evidence.is_some(),"audio_uploaded":false,"formal_library_write":false}))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn test_vectors(classes:Vec<String>)->Vectors {
        let prompts=classes.iter().map(|c|format!("This audio is a {} song.",c.split_once("---").map(|(_,s)|s).unwrap_or(c))).collect();
        let vectors=vec![vec![1f32;DIMS];classes.len()];
        Vectors{schema:"mixtape.clap-text-vectors.v1".into(),classes,prompts,source_model_revision:REVISION.into(),vectors,scores_are_calibrated_probabilities:false}
    }
    #[test] fn only_the_official_discogs400_vocabulary_is_accepted() {
        let tax=taxonomy::Taxonomy::official().unwrap();
        let official:Vec<String>=tax.names().into_iter().map(str::to_owned).collect();
        assert!(ensure_official_vocabulary(&tax,&test_vectors(official.clone())).is_ok());
        // the historical 71-class authored vocabulary cannot come back
        assert!(ensure_official_vocabulary(&tax,&test_vectors(vec!["Electronic---Techno".into()])).is_err());
        // a 400-name list with one invented name is refused as well
        let mut tampered=official;tampered[0]="坏DJ工具箱---House".into();
        assert!(ensure_official_vocabulary(&tax,&test_vectors(tampered)).is_err());
    }
    #[test] fn write_plan_example_for_the_importer_contract() {
        let tax=taxonomy::Taxonomy::official().unwrap();
        let decision=decision::decide(&tax,&[Candidate{class_name:"Electronic---Techno".into(),cosine_similarity:0.41},Candidate{class_name:"Electronic---Deep Techno".into(),cosine_similarity:0.39}],Some(&decision::TrackEvidence{id:"1".into(),online_available:true,online:vec![decision::OnlineTag{tag:"techno".into(),source:"bandcamp".into(),score:0.8}],library:Some(decision::LibraryExisting{genre:Some("Techno".into()),mytags:vec![],comment:Some("用户原文".into())}),note:None})).unwrap();
        let plan=decision::style_write_plan(&tax,&decision,"1",&decision::ExistingFields{genre:Some("Techno".into()),mytags:vec![],comment:Some("用户原文".into())},&decision::WriteAcceptance{genre:true,mytag:true,comment:true},"2026-10-14T18:10:00+08:00").unwrap();
        assert_eq!(plan.verdict,"confirmed");assert!(!plan.auto_write);
        let text=serde_json::to_string_pretty(&plan).unwrap();
        println!("{text}");
        assert!(text.contains("mixtape.style-write-plan.v1") && text.contains("[MIXTAPE]style=Electronic---Techno; source=model+online[/MIXTAPE]"));
    }
    #[test] fn invalid_pcm_refused(){assert!(features(&[]).is_err());assert!(features(&[f32::NAN]).is_err());assert!(features(&vec![0.;SAMPLES+1]).is_err());}
    #[test] fn silence_floor_finite(){assert!(features(&[0.]).unwrap().iter().all(|v|(*v+100.).abs()<0.0001));}
    #[test] fn reflected_edges_match(){assert_eq!(reflect(-1,10),1);assert_eq!(reflect(10,10),8);}
    #[test] fn invalid_embedding_refused(){assert!(normalize(&mut[0.;DIMS]).is_err());assert!(normalize(&mut[f32::INFINITY;DIMS]).is_err());}
    #[test] fn poisoned_cache_rejected(){let a=json!({"sha256":"a","bytes":10});let mut c=Cached{schema:"mixtape.style-cache.v1".into(),binding:"b".into(),audio_sha256:"a".into(),audio_bytes:10,candidates:vec![Candidate{class_name:"Electronic---House".into(),cosine_similarity:0.3}],segments:vec![0]};let classes=vec!["Electronic---House".into()];assert!(validate_cached(&c,"b",&a,&classes).is_ok());c.candidates[0].cosine_similarity=1.2;assert!(validate_cached(&c,"b",&a,&classes).is_err());c.candidates[0].cosine_similarity=0.3;assert!(validate_cached(&c,"different",&a,&classes).is_err());}
}
