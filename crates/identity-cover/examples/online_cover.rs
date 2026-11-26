//! Explicit CLI canary; creates only a new F-drive session. No media inputs.
use huaidj_identity_cover::{Metadata, online_cover, public_source::{acquisition as acq, transport::{PublicTransport,Route}}};
use std::{path::PathBuf,fs};

/// Guard for the ignored re-verification tests: whatever root they are pointed
/// at must be an owned test-data root declared through `MIXTAPE_TEST_DATA_ROOT`
/// (example: `D:/mixtape-tests`), never an undeclared drive root.
fn assert_owned(path: &std::path::Path) {
    let root = std::env::var("MIXTAPE_TEST_DATA_ROOT")
        .unwrap_or_else(|_| panic!(
            "MIXTAPE_TEST_DATA_ROOT must be set to the owned test-data root this ignored re-verification test may write into (example: D:\\mixtape-tests)"
        ));
    let norm = |s: &str| s.to_ascii_uppercase().replace('/', "\\");
    let mut root_norm = norm(&root);
    if !root_norm.ends_with('\\') {
        root_norm.push('\\');
    }
    assert!(
        norm(&path.to_string_lossy()).starts_with(&root_norm),
        "{} must stay under MIXTAPE_TEST_DATA_ROOT ({root})",
        path.display()
    );
}

fn main(){
    let args=std::env::args().skip(1).collect::<Vec<_>>();assert!(args.len()==2 || (args.len()==3 && ["--resume","--resume-domestic","--resume-album-policy","--resume-specific-album","--resume-specific-domestic"].contains(&args[2].as_str())),"metadata JSON and F data root required");
    let metadata:Metadata=serde_json::from_slice(&fs::read(&args[0]).unwrap()).unwrap();
    let root=PathBuf::from(&args[1]);assert_owned(&root);assert!(if args.len()==3{root.exists()}else{!root.exists()});
    let out=root.join(if args.len()==3{match args[2].as_str(){"--resume-domestic"=>"domestic-canary","--resume-album-policy"=>"album-policy-v2","--resume-specific-album"=>"album-specific-v2","--resume-specific-domestic"=>"domestic-specific-v2",_=>"resume-parser"}}else{"session"});assert!(!out.exists());fs::create_dir_all(&out).unwrap();
    let value=online_cover::search(&metadata,&out,&root.join("cache"),&root,&out.join("cancel.json"),Route::Direct,&mut PublicTransport::new(Route::Direct)).unwrap();
    let proof=serde_json::json!({"status":value["status"],"ready_images":value["ready_images"],"providers":value["providers"],"network_requests":value["network_requests"],"route":"direct_winhttp_no_proxy","no_audio_input":true,"result_sha256":acq::hash(&fs::read(out.join("online-result.json")).unwrap())});
    acq::save(&out.join("READBACK.json"),&proof).unwrap();println!("{}",proof);
}
