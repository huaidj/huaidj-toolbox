use dj_audio_bridge::decrypt;
use std::path::PathBuf;

fn fixture(name: &str, kind: &str) -> Vec<u8> {
    // Opt in to the unchanged private historical oracle, or use redistributable
    // generated fixtures. Every byte comparison is retained in both modes.
    std::fs::read(
        std::env::var_os("MIXTAPE_QMC_TEST_FIXTURES").map(PathBuf::from).unwrap_or_else(||
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/synthetic-qmc"))
            .join(format!("{name}_{kind}.bin")),
    )
    .unwrap()
}

#[test]
fn static_audio_matches_pinned_expected_bytes() {
    let mut input = fixture("qmc0_static", "raw");
    input.extend(fixture("qmc0_static", "suffix"));
    let actual = decrypt(&input, "test.qmc0", None).unwrap().bytes;
    let expected = fixture("qmc0_static", "target");
    assert!(
        actual == expected,
        "static mismatch: actual {} bytes / expected {}; first difference {:?}",
        actual.len(),
        expected.len(),
        actual.iter().zip(&expected).position(|(a, b)| a != b)
    );
}

#[test]
fn map_and_rc4_containers_match_pinned_expected_bytes() {
    for name in ["mflac_map", "mgg_map", "mflac_rc4", "mflac0_rc4"] {
        let mut input = fixture(name, "raw");
        input.extend(fixture(name, "suffix"));
        let ext = if name.starts_with("mgg") {
            "mgg"
        } else {
            "mflac"
        };
        let actual = decrypt(&input, &format!("test.{ext}"), None).unwrap().bytes;
        assert!(
            actual == fixture(name, "target"),
            "independent vector mismatch: {name}"
        );
    }
}

#[test]
fn malformed_short_files_are_errors_instead_of_panics() {
    for ext in ["mflac", "mgg", "qmc0", "kgg", "kgm", "vpr", "kwm"] {
        for len in 0..80 {
            let bytes = vec![0; len];
            assert!(
                std::panic::catch_unwind(|| decrypt(&bytes, &format!("test.{ext}"), None))
                    .unwrap()
                    .is_err()
            );
        }
    }
}
