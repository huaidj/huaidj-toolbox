//! Test fixture producer only: no network, no audio reads, no DB write.
//! Never used by the shipped runtime. Shared Rust runs the acquisition pipeline.
use huaidj_identity_cover::{
    inspect_ncm,
    public_source::{acquisition::*, transport::*},
};
use serde_json::json;
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};
const REC: &str = "00000000-0000-0000-0000-000000000001";
const REL: &str = "00000000-0000-0000-0000-000000000002";
struct Fixture {
    target: Target,
}
impl Transport for Fixture {
    fn get(&mut self, url: &str, _: usize, _: &Path) -> Result<Reply, Fault> {
        let r = json!({"id":REC,"title":self.target.metadata.title,"artist-credit":[{"name":self.target.metadata.artists.join(" & ")}],"releases":[{"id":REL,"title":self.target.metadata.album}]});
        let (mime, body) = if url.contains("recording?") {
            (
                "application/json",
                serde_json::to_vec(&json!({"recordings":[r]})).unwrap(),
            )
        } else if url.contains("musicbrainz.org/ws/2/release/") {
            ("application/json",serde_json::to_vec(&json!({"id":REL,"title":self.target.metadata.album,"media":[{"tracks":[{"recording":r}]}]})).unwrap())
        } else if url.ends_with("-500.jpg") {
            let b = include_bytes!("../../../fixtures/history/synthetic-v2/original.ncm");
            (
                "image/png",
                inspect_ncm(&mut Cursor::new(b), b.len() as u64)
                    .unwrap()
                    .cover_bytes,
            )
        } else {
            ("application/json",serde_json::to_vec(&json!({"release":format!("https://musicbrainz.org/release/{REL}"),"images":[{"id":"100","approved":true,"front":true}]})).unwrap())
        };
        Ok(Reply {
            status: 200,
            content_type: mime.into(),
            redirects: vec![],
            final_url: url.into(), redirect_evidence:vec![],
            body,
        })
    }
}
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(args.len(), 3, "INPUT_REQUEST NEW_SESSION OWNED_ROOT");
    let out = PathBuf::from(&args[1]);
    let root = PathBuf::from(&args[2]);
    assert!(out.starts_with(&root));
    assert!(!out.exists());
    fs::create_dir(&out).unwrap();
    let mut req: Request = serde_json::from_slice(&fs::read(&args[0]).unwrap()).unwrap();
    req.route = Route::Direct;
    req.cache = out.join("synthetic-cache");
    req.recording = Some(REC.into());
    req.release = Some(REL.into());
    req.cancel_marker = out.join("cancel.json");
    let target = req.target.clone();
    save(&out.join("source-request.json"), &req).unwrap();
    let v = run(&req, &out, &root, &mut Fixture { target }).unwrap();
    assert_eq!(v["acquisition_evidence"], "synthetic_fixture");
    assert_eq!(v["status"], "identityUncertain");
    save(&out.join("source-receipt.json"),&json!({"schema":"mixtape.public-cover-receipt.v1","owned_workdir":root,"session":out,"request_sha256":hash(&fs::read(out.join("source-request.json")).unwrap()),"result_sha256":hash(&fs::read(out.join("source-result.json")).unwrap())})).unwrap();
    println!(
        "{}",
        json!({"session":out,"synthetic_fixture":true,"public_network":false,"real_cover_correctness":false})
    );
}
