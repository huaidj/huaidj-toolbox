#![cfg(windows)]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

#[path = "support/scan_tools.rs"]
mod scan_tools;

fn invoke(args: &[&str]) -> (i32, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        serde_json::from_slice(&out.stdout).unwrap(),
    )
}

#[test]
fn discovery_install_report_and_actual_scans_have_the_same_formats() {
    let Some(tools_dir) = scan_tools::or_skip(
        "discovery_consistency::discovery_install_report_and_actual_scans_have_the_same_formats",
    ) else {
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("evidence")
        .join(format!(
            "discovery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    fs::create_dir(&root).unwrap();
    let exe = fs::read(env!("CARGO_BIN_EXE_HuaiDJAudioCheck")).unwrap();
    let manifest = root.join("package.json");
    fs::write(&manifest, serde_json::to_vec(&json!({"schema":"urn:mixtape:audio-check:package:1",
        "version":env!("CARGO_PKG_VERSION"),"exe_sha256":format!("{:x}",Sha256::digest(&exe)),"exe_size_bytes":exe.len()})).unwrap()).unwrap();
    let (code, caps) = invoke(&["--capabilities", "--json"]);
    assert_eq!(code, 0);
    let formats = &caps["result"]["scan_audio"]["formats"];
    // The real capability list is `huaidj_audio_check_native::support::CONTAINERS`
    // (11 containers: wav, flac, mp3, aac, m4a, aiff, ogg, asf, wv, caf, ape, declared
    // by scanner 0.3.5-formats.2 in support.rs:4). Comparing against that single source
    // of truth is what this declaration test is for: the old literal five-format list
    // (wav, flac, mp3, aac, m4a) had drifted from the scanner and the install/report
    // output, so the test could neither fail nor pass honestly.
    assert_eq!(
        formats
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap())
            .collect::<Vec<_>>(),
        huaidj_audio_check_native::support::CONTAINERS.to_vec(),
        "declared scan formats must equal support::CONTAINERS"
    );
    let limits = &caps["result"]["scan_audio"]["format_constraints"];
    for kind in ["aac", "m4a"] {
        assert_eq!(limits[kind]["audio_codec"], "aac");
        assert_eq!(limits[kind]["profile"], "LC");
        assert_eq!(limits[kind]["sample_rates_hz"], json!([44100, 48000]));
        assert_eq!(limits[kind]["channels"], json!([1, 2]));
    }
    assert_eq!(limits["aac"]["crc_protected"], false);
    assert_eq!(limits["m4a"]["fragmented"], false);
    let tools = tools_dir.to_str().unwrap();
    let (code, install) = invoke(&[
        "--check-install",
        "--tools-dir",
        tools,
        "--manifest",
        manifest.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    assert_eq!(&install["supported_containers"], formats);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("evidence/characterization/fixtures");
    let paths: Vec<_> = formats
        .as_array()
        .unwrap()
        .iter()
        .map(|kind| fixture.join(format!("tone.{}", kind.as_str().unwrap())))
        .collect();
    let before: Vec<_> = paths
        .iter()
        .map(|p| format!("{:x}", Sha256::digest(fs::read(p).unwrap())))
        .collect();
    let files = root.join("files.json");
    fs::write(&files, serde_json::to_vec(&paths).unwrap()).unwrap();
    let run = root.join("run");
    let (code, job) = invoke(&[
        "--scan-audio",
        files.to_str().unwrap(),
        run.to_str().unwrap(),
        "--tools-dir",
        tools,
        "--manifest",
        manifest.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{job}");
    let report: Value =
        serde_json::from_slice(&fs::read(run.join("report.json")).unwrap()).unwrap();
    assert_eq!(&report["supported_containers"], formats);
    let actual: Vec<_> = report["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            assert_eq!(item["status"], "success");
            assert_eq!(item["decode_integrity"], "completed");
            assert_eq!(item["pcm_integrity"], "completed");
            item["facts"]["container"].clone()
        })
        .collect();
    assert_eq!(Value::Array(actual), *formats);
    for (p, sha) in paths.iter().zip(before) {
        assert_eq!(format!("{:x}", Sha256::digest(fs::read(p).unwrap())), sha);
    }
    let mut bad = Vec::new();
    for kind in ["aac", "m4a"] {
        let b = fs::read(fixture.join(format!("tone.{kind}"))).unwrap();
        let p = root.join(format!("truncated.{kind}"));
        fs::write(&p, &b[..b.len() - 3]).unwrap();
        bad.push(p);
    }
    let files = root.join("bad.json");
    fs::write(&files, serde_json::to_vec(&bad).unwrap()).unwrap();
    let run = root.join("bad-run");
    let (code, job) = invoke(&[
        "--scan-audio",
        files.to_str().unwrap(),
        run.to_str().unwrap(),
        "--tools-dir",
        tools,
        "--manifest",
        manifest.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 3, "{job}");
    for item in job["items"].as_array().unwrap() {
        assert_eq!(item["status"], "failed");
    }
}
