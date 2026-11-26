//! 端到端测试：直接驱动真实的 `HuaiDJUpdate` 二进制 + 合成更新包（本地文件源）。
//!
//! 覆盖：
//! - 正向：check → apply → status → rollback 全链路，暂存目录里是逐字节一致的已验证文件；
//! - 负向①：篡改资产字节 → 拒绝（SHA-256 不符），不合格副本被删除；
//! - 负向②：篡改清单（版本/体积）→ 拒绝（签名对不上）；
//! - 负向③：签名缺失 / 未知公钥 / 签名被改 / 无内置公钥（占位）→ 拒绝；
//! - 负向④：降级 → 默认拒绝；显式 --allow-downgrade 才允许；
//! - 负向⑤：无网络源 / 源目录不存在 / 资产缺失 → 白话提示 + 明确退出码，不 panic、不联网；
//! - 负向⑥：当前版本低于 min_supported_from → 拒绝。

use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_HuaiDJUpdate");
const TEST_SEED_HEX: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
const OTHER_SEED_HEX: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";

fn hex_to_seed(hex: &str) -> [u8; 32] {
    huaidj_update_core::ed25519::hex_decode(hex)
        .unwrap()
        .as_slice()
        .try_into()
        .unwrap()
}

fn test_pubkey_hex() -> String {
    huaidj_update_core::hex_encode(&huaidj_update_core::ed25519::public_key_from_seed(
        &hex_to_seed(TEST_SEED_HEX),
    ))
}

/// 可复现的伪随机字节（只为造合成资产，不是密码学随机）。
fn pseudo_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        out.push((x >> 33) as u8);
    }
    out
}

fn scratch(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/ota-scratch")
        .join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(BIN)
        .args(args)
        .output()
        .expect("CLI 应当能启动");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

struct PackBuilder {
    dir: PathBuf,
    version: String,
    min_supported_from: Option<String>,
    channel: String,
    asset_name: String,
    asset_bytes: Vec<u8>,
    sign_with: Option<&'static str>,
    key_id: String,
    mutate_json: Option<Box<dyn Fn(&mut serde_json::Value)>>,
    mutate_after_sign: Option<Box<dyn Fn(String) -> String>>,
}

impl PackBuilder {
    fn new(dir: &Path, version: &str, asset_name: &str, asset_bytes: Vec<u8>) -> PackBuilder {
        PackBuilder {
            dir: dir.to_path_buf(),
            version: version.to_string(),
            min_supported_from: None,
            channel: "stable".to_string(),
            asset_name: asset_name.to_string(),
            asset_bytes,
            sign_with: None,
            key_id: "test-key".to_string(),
            mutate_json: None,
            mutate_after_sign: None,
        }
    }

    fn min_supported_from(mut self, v: &str) -> Self {
        self.min_supported_from = Some(v.to_string());
        self
    }

    fn sign_with(mut self, seed_hex: &'static str) -> Self {
        self.sign_with = Some(seed_hex);
        self
    }

    fn key_id(mut self, id: &str) -> Self {
        self.key_id = id.to_string();
        self
    }

    fn mutate_json(mut self, f: impl Fn(&mut serde_json::Value) + 'static) -> Self {
        self.mutate_json = Some(Box::new(f));
        self
    }

    fn mutate_after_sign(mut self, f: impl Fn(String) -> String + 'static) -> Self {
        self.mutate_after_sign = Some(Box::new(f));
        self
    }

    /// 写出资产 + 清单（按需签名），返回 (资产路径, 清单路径)。
    fn build(&self) -> (PathBuf, PathBuf) {
        std::fs::create_dir_all(&self.dir).unwrap();
        let asset_path = self.dir.join(&self.asset_name);
        std::fs::write(&asset_path, &self.asset_bytes).unwrap();

        let mut json = serde_json::json!({
            "schema": "mixtape.update-manifest.v1",
            "channel": self.channel,
            "version": self.version,
            "published_at": "2026-11-01T00:00:00Z",
            "assets": [{
                "kind": "full",
                "name": self.asset_name,
                "size": self.asset_bytes.len(),
                "sha256": huaidj_update_core::sha256::hash_bytes(&self.asset_bytes),
                "url": self.asset_name,
            }],
        });
        if let Some(min) = &self.min_supported_from {
            json["min_supported_from"] = serde_json::json!(min);
        }
        if let Some(f) = &self.mutate_json {
            f(&mut json);
        }
        let unsigned = serde_json::to_string_pretty(&json).unwrap();
        let unsigned_path = self.dir.join("unsigned.json");
        std::fs::write(&unsigned_path, &unsigned).unwrap();

        let manifest_path = self.dir.join(huaidj_update_core::MANIFEST_FILE_NAME);
        let text = match self.sign_with {
            Some(seed) => {
                let (code, _stdout, stderr) = run_cli(&[
                    "sign",
                    "--key",
                    seed,
                    "--in",
                    unsigned_path.to_str().unwrap(),
                    "--out-file",
                    manifest_path.to_str().unwrap(),
                    "--key-id",
                    &self.key_id,
                ]);
                assert_eq!(code, 0, "sign 应当成功，stderr={}", stderr);
                std::fs::read_to_string(&manifest_path).unwrap()
            }
            None => unsigned.clone(),
        };
        let text = match &self.mutate_after_sign {
            Some(f) => f(text),
            None => text,
        };
        std::fs::write(&manifest_path, &text).unwrap();
        (asset_path, manifest_path)
    }
}

fn check_args(source: &Path, current: &str, pubkey: &str) -> Vec<String> {
    vec![
        "check".to_string(),
        "--source".to_string(),
        source.to_str().unwrap().to_string(),
        "--current".to_string(),
        current.to_string(),
        "--pinned-key-hex".to_string(),
        pubkey.to_string(),
        "--pinned-key-id".to_string(),
        "test-key".to_string(),
    ]
}

fn apply_args(source: &Path, out: &Path, current: &str, pubkey: &str) -> Vec<String> {
    let mut v = vec!["apply".to_string()];
    v.extend(check_args(source, current, pubkey).into_iter().skip(1));
    v.push("--out".to_string());
    v.push(out.to_str().unwrap().to_string());
    v
}

fn as_strs(v: &[String]) -> Vec<&str> {
    v.iter().map(|s| s.as_str()).collect()
}

// ---------------------------------------------------------------------------

#[test]
fn e2e_local_source_check_apply_status_rollback() {
    let root = scratch("e2e-local");
    let pack = root.join("pack");
    let pack_dir = pack.clone();
    let asset = pseudo_bytes(128 * 1024, 42);
    let (asset_path, _manifest) = PackBuilder::new(&pack_dir, "0.2.0", "HuaiDJToolbox.exe", asset)
        .sign_with(TEST_SEED_HEX)
        .build();

    let pubkey = test_pubkey_hex();
    let out = root.join("out");

    // 1) check（不写任何文件）
    let args = check_args(&pack, "0.1.0", &pubkey);
    let (code, stdout, stderr) = run_cli(&as_strs(&args));
    assert_eq!(code, 0, "check 应成功：stdout={} stderr={}", stdout, stderr);
    assert!(stdout.contains("发现新版本 0.2.0"), "stdout={}", stdout);
    assert!(!out.exists(), "check 不应创建输出目录");

    // 2) check --deep（全量 SHA-256）
    let mut deep = args.clone();
    deep.push("--deep".to_string());
    let (code, stdout, _) = run_cli(&as_strs(&deep));
    assert_eq!(code, 0, "check --deep 应成功：{}", stdout);

    // 3) apply（下载 → 三重校验 → 暂存）
    let args = apply_args(&pack, &out, "0.1.0", &pubkey);
    let (code, stdout, stderr) = run_cli(&as_strs(&args));
    assert_eq!(code, 0, "apply 应成功：stdout={} stderr={}", stdout, stderr);
    assert!(stdout.contains("三重校验"), "stdout={}", stdout);
    assert!(
        stdout.contains("尚未替换任何正在运行的程序"),
        "stdout={}",
        stdout
    );

    let staged_dir = out.join("install").join("0.2.0");
    let staged_asset = staged_dir.join("HuaiDJToolbox.exe");
    let downloaded = out
        .join("downloads")
        .join("0.2.0")
        .join("HuaiDJToolbox.exe");
    assert!(downloaded.is_file(), "下载副本应存在");
    assert!(staged_asset.is_file(), "暂存文件应存在");
    assert!(staged_dir.join("install-info.json").is_file());
    assert!(staged_dir
        .join(huaidj_update_core::MANIFEST_FILE_NAME)
        .is_file());
    assert!(out.join("state.json").is_file());

    // 暂存文件与源资产逐字节一致，且哈希与清单一致
    let staged_bytes = std::fs::read(&staged_asset).unwrap();
    assert_eq!(staged_bytes, std::fs::read(&asset_path).unwrap());
    let (digest, size) = huaidj_update_core::sha256::hash_file_with_size(&staged_asset).unwrap();
    assert_eq!(size, pseudo_bytes(128 * 1024, 42).len() as u64);
    assert_eq!(
        digest,
        huaidj_update_core::sha256::hash_bytes(&pseudo_bytes(128 * 1024, 42))
    );

    // 4) state.json 内容
    let state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("state.json")).unwrap()).unwrap();
    assert_eq!(state["current_version"], "0.2.0");
    assert_eq!(state["previous_version"], "0.1.0");
    assert_eq!(state["schema"], "mixtape.update-state.v1");

    // 5) 只在 --out 目录里写：更新包目录内容不变
    let mut pack_entries: Vec<String> = std::fs::read_dir(&pack)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    pack_entries.sort();
    assert!(
        pack_entries
            .iter()
            .all(|e| e != "state.json" && e != "install" && e != "downloads"),
        "不应写回更新包目录：{:?}",
        pack_entries
    );

    // 6) status
    let args = ["status", "--out", out.to_str().unwrap()];
    let (code, stdout, stderr) = run_cli(&args);
    assert_eq!(code, 0, "status 应成功：{}", stderr);
    assert!(stdout.contains("0.2.0"), "stdout={}", stdout);

    // 7) 第二个更新包 → apply → rollback 回到 0.2.0
    let pack2 = root.join("pack2");
    let (_, _) = PackBuilder::new(
        &pack2,
        "0.3.0",
        "HuaiDJToolbox.exe",
        pseudo_bytes(64 * 1024, 7),
    )
    .sign_with(TEST_SEED_HEX)
    .build();
    let args = apply_args(&pack2, &out, "0.2.0", &pubkey);
    let (code, stdout, stderr) = run_cli(&as_strs(&args));
    assert_eq!(code, 0, "第二次 apply 应成功：{} {}", stdout, stderr);
    let state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("state.json")).unwrap()).unwrap();
    assert_eq!(state["current_version"], "0.3.0");
    assert_eq!(state["previous_version"], "0.2.0");

    let args = ["rollback", "--out", out.to_str().unwrap()];
    let (code, stdout, stderr) = run_cli(&args);
    assert_eq!(code, 0, "rollback 应成功：{} {}", stdout, stderr);
    assert!(stdout.contains("已回滚到 0.2.0"), "stdout={}", stdout);
    let state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("state.json")).unwrap()).unwrap();
    assert_eq!(state["current_version"], "0.2.0");
    assert_eq!(state["previous_version"], "0.3.0");
}

#[test]
fn negative_1_tampered_asset_bytes_refused() {
    let root = scratch("neg1-tampered-asset");
    let pack = root.join("pack");
    let asset = pseudo_bytes(64 * 1024, 99);
    let (asset_path, _) = PackBuilder::new(&pack, "0.2.0", "HuaiDJToolbox.exe", asset)
        .sign_with(TEST_SEED_HEX)
        .build();
    let pubkey = test_pubkey_hex();
    let out = root.join("out");

    // 篡改资产中的一个字节（大小不变）
    let mut bytes = std::fs::read(&asset_path).unwrap();
    bytes[1234] ^= 0x01;
    std::fs::write(&asset_path, &bytes).unwrap();

    // check（不 deep）看大小：看不出问题——这正是 check 与 apply 的分工
    let (code, _, _) = run_cli(&as_strs(&check_args(&pack, "0.1.0", &pubkey)));
    assert_eq!(code, 0, "浅检查只看大小，不应发现字节被改");

    // check --deep 应当发现
    let mut args = check_args(&pack, "0.1.0", &pubkey);
    args.push("--deep".to_string());
    let (code, _, stderr) = run_cli(&as_strs(&args));
    assert_eq!(code, 6, "deep 检查应判为资产校验失败：{}", stderr);
    assert!(stderr.contains("SHA-256"), "stderr={}", stderr);

    // apply 必须拒绝，并删除不合格副本
    let (code, _, stderr) = run_cli(&as_strs(&apply_args(&pack, &out, "0.1.0", &pubkey)));
    assert_eq!(code, 6, "apply 应拒绝被篡改的资产：{}", stderr);
    assert!(stderr.contains("内容不符"), "stderr={}", stderr);
    assert!(
        !out.join("downloads")
            .join("0.2.0")
            .join("HuaiDJToolbox.exe")
            .exists(),
        "不合格副本必须被删除"
    );
    assert!(
        !out.join("install")
            .join("0.2.0")
            .join("HuaiDJToolbox.exe")
            .exists(),
        "被拒绝的资产不得进入暂存目录"
    );
}

#[test]
fn negative_2_tampered_manifest_refused_by_signature() {
    let root = scratch("neg2-tampered-manifest");
    let pack = root.join("pack");
    let (_, manifest) =
        PackBuilder::new(&pack, "0.2.0", "HuaiDJToolbox.exe", pseudo_bytes(4096, 5))
            .sign_with(TEST_SEED_HEX)
            .build();
    let pubkey = test_pubkey_hex();
    let original = std::fs::read_to_string(&manifest).unwrap();

    // (a) 改版本号（不重新签名）
    let tampered = original.replace("\"version\": \"0.2.0\"", "\"version\": \"9.9.9\"");
    assert_ne!(tampered, original);
    std::fs::write(&manifest, &tampered).unwrap();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack, "0.1.0", &pubkey)));
    assert_eq!(code, 4, "改版本应验签失败：{}", stderr);
    assert!(stderr.contains("签名与清单内容对不上"), "stderr={}", stderr);

    // (b) 改体积（不重新签名）
    let tampered = original.replace("\"size\": 4096", "\"size\": 1");
    if tampered != original {
        std::fs::write(&manifest, &tampered).unwrap();
        let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack, "0.1.0", &pubkey)));
        assert_eq!(code, 4, "改体积应验签失败：{}", stderr);
    }

    // (c) 改 hash（不重新签名）
    let tampered = original.replace(
        &huaidj_update_core::sha256::hash_bytes(&pseudo_bytes(4096, 5))[0..8],
        "deadbeef",
    );
    assert_ne!(tampered, original, "应当找到了哈希片段");
    std::fs::write(&manifest, &tampered).unwrap();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack, "0.1.0", &pubkey)));
    assert_eq!(code, 4, "改哈希应验签失败：{}", stderr);
}

#[test]
fn negative_3_signature_missing_unknown_wrong_and_placeholder() {
    let root = scratch("neg3-signature");
    let pubkey = test_pubkey_hex();

    // (a) 完全没有签名
    let pack_a = root.join("pack-a");
    let (_, manifest_a) =
        PackBuilder::new(&pack_a, "0.2.0", "HuaiDJToolbox.exe", pseudo_bytes(1024, 1)).build();
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_a).unwrap()).unwrap();
    assert!(json.get("signature").is_none());
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack_a, "0.1.0", &pubkey)));
    assert_eq!(code, 4, "缺签名应拒绝：{}", stderr);
    assert!(stderr.contains("没有签名"), "stderr={}", stderr);

    // (b) 未知公钥（清单声明了另一把 key_id，本机不认识）
    let pack_b = root.join("pack-b");
    PackBuilder::new(&pack_b, "0.2.0", "HuaiDJToolbox.exe", pseudo_bytes(1024, 2))
        .sign_with(OTHER_SEED_HEX)
        .key_id("other-key")
        .build();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack_b, "0.1.0", &pubkey)));
    assert_eq!(code, 4, "未知公钥应拒绝：{}", stderr);
    assert!(stderr.contains("未知公钥"), "stderr={}", stderr);

    // (b2) key_id 认识但签名用的是另一把钥匙 → 不匹配
    let pack_b2 = root.join("pack-b2");
    PackBuilder::new(
        &pack_b2,
        "0.2.0",
        "HuaiDJToolbox.exe",
        pseudo_bytes(1024, 20),
    )
    .sign_with(OTHER_SEED_HEX)
    .build();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack_b2, "0.1.0", &pubkey)));
    assert_eq!(code, 4, "钥匙不匹配应拒绝：{}", stderr);
    assert!(stderr.contains("签名与清单内容对不上"), "stderr={}", stderr);

    // (c) 签名被改（长度对、内容错）
    let pack_c = root.join("pack-c");
    let (_, manifest_c) =
        PackBuilder::new(&pack_c, "0.2.0", "HuaiDJToolbox.exe", pseudo_bytes(1024, 3))
            .sign_with(TEST_SEED_HEX)
            .build();
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_c).unwrap()).unwrap();
    let value = json["signature"]["value"].as_str().unwrap().to_string();
    let mut chars: Vec<char> = value.chars().collect();
    chars[10] = if chars[10] == 'a' { 'b' } else { 'a' };
    json["signature"]["value"] = serde_json::json!(chars.into_iter().collect::<String>());
    std::fs::write(&manifest_c, serde_json::to_string_pretty(&json).unwrap()).unwrap();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack_c, "0.1.0", &pubkey)));
    assert_eq!(code, 4, "被改的签名应拒绝：{}", stderr);

    // (d) 没有内置公钥（占位）时必须拒绝，并给出白话原因
    let pack_d = root.join("pack-d");
    PackBuilder::new(&pack_d, "0.2.0", "HuaiDJToolbox.exe", pseudo_bytes(1024, 4))
        .sign_with(TEST_SEED_HEX)
        .build();
    let args = [
        "check",
        "--source",
        pack_d.to_str().unwrap(),
        "--current",
        "0.1.0",
    ];
    let (code, _, stderr) = run_cli(&args);
    assert_eq!(code, 4, "占位公钥下必须拒绝：{}", stderr);
    assert!(stderr.contains("占位"), "stderr={}", stderr);
}

#[test]
fn negative_4_downgrade_refused_unless_explicit() {
    let root = scratch("neg4-downgrade");
    let pack = root.join("pack");
    PackBuilder::new(&pack, "0.1.0", "HuaiDJToolbox.exe", pseudo_bytes(2048, 6))
        .sign_with(TEST_SEED_HEX)
        .build();
    let pubkey = test_pubkey_hex();

    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack, "0.2.0", &pubkey)));
    assert_eq!(code, 7, "降级应被拒绝：{}", stderr);
    assert!(stderr.contains("低于当前版本"), "stderr={}", stderr);
    assert!(stderr.contains("--allow-downgrade"), "stderr={}", stderr);

    let mut args = check_args(&pack, "0.2.0", &pubkey);
    args.push("--allow-downgrade".to_string());
    let (code, stdout, stderr) = run_cli(&as_strs(&args));
    assert_eq!(code, 0, "显式允许后应放行：{} {}", stdout, stderr);

    // 同版本 → 已是最新（退出码 10，不是错误）
    let (code, stdout, _) = run_cli(&as_strs(&check_args(&pack, "0.1.0", &pubkey)));
    assert_eq!(code, 10, "同版本应报「已是最新」：{}", stdout);
    assert!(stdout.contains("已是最新版本"), "stdout={}", stdout);
}

#[test]
fn negative_5_no_network_and_missing_sources() {
    let root = scratch("neg5-sources");
    let pubkey = test_pubkey_hex();

    // (a) 默认（未配置）
    let (code, _, stderr) = run_cli(&["check", "--current", "0.1.0"]);
    assert_eq!(code, 2, "默认未配置应给退出码 2：{}", stderr);
    assert!(stderr.contains("更新源未配置"), "stderr={}", stderr);
    assert!(stderr.contains("不会联网"), "stderr={}", stderr);

    // (b) 网络地址 → 本轮不联网，也必须不卡住
    let started = std::time::Instant::now();
    let (code, _, stderr) = run_cli(&[
        "check",
        "--source",
        "https://updates.example.invalid/mixtape.update-manifest.json",
        "--current",
        "0.1.0",
    ]);
    assert_eq!(code, 2, "网络源应视为未配置：{}", stderr);
    assert!(stderr.contains("没有发起任何网络请求"), "stderr={}", stderr);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "不应等待网络超时：{:?}",
        started.elapsed()
    );

    // (c) 源目录不存在（路径当清单文件处理）
    let missing = root
        .join("not-there")
        .join(huaidj_update_core::MANIFEST_FILE_NAME);
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&missing, "0.1.0", &pubkey)));
    assert_eq!(code, 2, "源不存在应给退出码 2：{}", stderr);
    assert!(stderr.contains("没有找到更新清单文件"), "stderr={}", stderr);

    // (d) 目录存在但没有清单文件
    let empty_dir = root.join("empty");
    std::fs::create_dir_all(&empty_dir).unwrap();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&empty_dir, "0.1.0", &pubkey)));
    assert_eq!(code, 2, "空目录应给退出码 2：{}", stderr);

    // (e) 清单在，但资产缺失
    let pack = root.join("pack");
    let (asset_path, _) =
        PackBuilder::new(&pack, "0.2.0", "HuaiDJToolbox.exe", pseudo_bytes(512, 8))
            .sign_with(TEST_SEED_HEX)
            .build();
    std::fs::remove_file(&asset_path).unwrap();
    let pubkey = test_pubkey_hex();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack, "0.1.0", &pubkey)));
    assert_eq!(code, 5, "资产缺失应给退出码 5：{}", stderr);
    assert!(stderr.contains("缺少文件"), "stderr={}", stderr);

    // (f) 清单不是合法 JSON
    let pack_f = root.join("pack-f");
    std::fs::create_dir_all(&pack_f).unwrap();
    std::fs::write(
        pack_f.join(huaidj_update_core::MANIFEST_FILE_NAME),
        b"{oops",
    )
    .unwrap();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack_f, "0.1.0", &pubkey)));
    assert_eq!(code, 3, "坏清单应给退出码 3：{}", stderr);

    // (g) 未知字段（签名后被人塞了一个字段）
    let pack_g = root.join("pack-g");
    PackBuilder::new(&pack_g, "0.2.0", "HuaiDJToolbox.exe", pseudo_bytes(128, 9))
        .sign_with(TEST_SEED_HEX)
        .mutate_after_sign(|text| {
            let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
            v["extra_field"] = serde_json::json!(true);
            serde_json::to_string_pretty(&v).unwrap()
        })
        .build();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack_g, "0.1.0", &pubkey)));
    assert_eq!(code, 3, "未知字段应给退出码 3：{}", stderr);
    assert!(stderr.contains("未知字段"), "stderr={}", stderr);
}

#[test]
fn negative_6_below_min_supported_from_refused() {
    let root = scratch("neg6-min-from");
    let pack = root.join("pack");
    PackBuilder::new(&pack, "0.2.0", "HuaiDJToolbox.exe", pseudo_bytes(256, 10))
        .sign_with(TEST_SEED_HEX)
        .min_supported_from("0.1.5")
        .build();
    let pubkey = test_pubkey_hex();
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack, "0.1.0", &pubkey)));
    assert_eq!(code, 7, "低于 min_supported_from 应拒绝：{}", stderr);
    assert!(stderr.contains("太旧"), "stderr={}", stderr);
    // 满足最低版本时放行
    let (code, _, stderr) = run_cli(&as_strs(&check_args(&pack, "0.1.5", &pubkey)));
    assert_eq!(code, 0, "满足最低版本应放行：{}", stderr);
}

#[test]
fn rollback_refuses_when_staged_file_was_modified() {
    let root = scratch("rollback-tamper");
    let pack = root.join("pack");
    let (_, _) = PackBuilder::new(&pack, "0.2.0", "HuaiDJToolbox.exe", pseudo_bytes(4096, 11))
        .sign_with(TEST_SEED_HEX)
        .build();
    let pubkey = test_pubkey_hex();
    let out = root.join("out");
    let (code, _, stderr) = run_cli(&as_strs(&apply_args(&pack, &out, "0.1.0", &pubkey)));
    assert_eq!(code, 0, "apply 应成功：{}", stderr);

    // 第二个版本，让 0.2.0 成为"上一版本"
    let pack2 = root.join("pack2");
    PackBuilder::new(&pack2, "0.3.0", "HuaiDJToolbox.exe", pseudo_bytes(2048, 12))
        .sign_with(TEST_SEED_HEX)
        .build();
    let (code, _, stderr) = run_cli(&as_strs(&apply_args(&pack2, &out, "0.2.0", &pubkey)));
    assert_eq!(code, 0, "第二次 apply 应成功：{}", stderr);

    // 篡改 0.2.0 暂存目录里的文件 → 回滚必须拒绝
    let staged = out.join("install").join("0.2.0").join("HuaiDJToolbox.exe");
    let mut bytes = std::fs::read(&staged).unwrap();
    bytes[10] ^= 0xff;
    std::fs::write(&staged, &bytes).unwrap();

    let args = ["rollback", "--out", out.to_str().unwrap()];
    let (code, _, stderr) = run_cli(&args);
    assert_eq!(code, 6, "暂存文件被改后回滚应拒绝：{}", stderr);
    assert!(stderr.contains("中止回滚"), "stderr={}", stderr);

    // state 不应被改动
    let state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("state.json")).unwrap()).unwrap();
    assert_eq!(state["current_version"], "0.3.0");
}

#[test]
fn usage_errors_are_clear() {
    // apply 缺 --out
    let (code, _, stderr) = run_cli(&["apply", "--source", "not_configured"]);
    assert_eq!(code, 1, "缺 --out 应给用法错误：{}", stderr);
    assert!(stderr.contains("--out"), "stderr={}", stderr);

    // 未知命令
    let (code, _, stderr) = run_cli(&["frobnicate"]);
    assert_eq!(code, 1, "未知命令应给用法错误：{}", stderr);

    // --help 打印用法且退出 0
    let (code, stdout, _) = run_cli(&["--help"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("退出码"), "stdout 应含用法说明");

    // selftest：RFC 8032 自检
    let (code, stdout, stderr) = run_cli(&["selftest"]);
    assert_eq!(code, 0, "自检应通过：{}", stderr);
    assert!(stdout.contains("RFC 8032"), "stdout={}", stdout);

    // version
    let (code, stdout, _) = run_cli(&["version"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("not_configured"), "stdout={}", stdout);
}
