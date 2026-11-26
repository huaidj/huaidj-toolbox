// SPDX-License-Identifier: GPL-3.0-or-later
use std::{path::Path,sync::atomic::AtomicBool,fs::OpenOptions,io::Write};
use serde_json::json;
fn run()->anyhow::Result<()> {
    let args:Vec<_>=std::env::args_os().collect();
    if args.len()==2 && args[1]=="--version" {println!("HuaiDJStyle {} (commit {})",env!("CARGO_PKG_VERSION"),env!("HUAIDJ_GIT_SHORT"));return Ok(());}
    anyhow::ensure!(args.len()==3 || args.len()==4,"usage: HuaiDJStyle <request.json> <new-report.json> [evidence.json]");
    let input=huaidj_audio_prepare::ReadOnlyFile::open(Path::new(&args[1])).map_err(anyhow::Error::msg)?;
    let request:huaidj_style_classifier::Request=serde_json::from_slice(&input.raw_limit(32*1024*1024).map_err(anyhow::Error::msg)?)?;
    let output=Path::new(&args[2]);anyhow::ensure!(!output.exists(),"output_exists");
    let parent=output.parent().ok_or_else(||anyhow::anyhow!("output_parent"))?;
    huaidj_identity_cover::source_index::local_absolute(output).map_err(anyhow::Error::msg)?;
    huaidj_identity_cover::source_index::no_links(parent).map_err(anyhow::Error::msg)?;
    // Optional 4th argument: `mixtape.style-evidence.v1` (online source B and
    // existing-library source C). Without it the run degrades offline: B is
    // skipped but every track still gets a verdict.
    let evidence=if args.len()==4 {let (pin,value)=huaidj_style_classifier::load_evidence(Path::new(&args[3]))?;Some((pin,value))}else{None};
    let report=huaidj_style_classifier::analyze_with_evidence(&request,evidence.as_ref().map(|(_,value)|value),&AtomicBool::new(false),&|v|println!("{v}"))?;
    if let Some((pin,_))=&evidence {pin.check().map_err(anyhow::Error::msg)?;}
    input.check().map_err(anyhow::Error::msg)?;
    let mut file=OpenOptions::new().write(true).create_new(true).open(output)?;
    file.write_all(&serde_json::to_vec_pretty(&report)?)?;file.sync_all()?;
    println!("{}",json!({"status":report["status"],"report":output,"processed_count":report["processed_count"],"cache_hits":report["cache_hits"],"decision_counts":report["decision_counts"]}));Ok(())
}
fn main(){if let Err(e)=run(){eprintln!("{}",json!({"status":"ERROR","error":format!("{e:#}")}));std::process::exit(2);}}
