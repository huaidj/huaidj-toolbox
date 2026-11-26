//! `HuaiDJUpdate` —— 独立 CLI（OTA 更新地基的"可跑通"入口）。
//!
//! 设计约定：
//! - 默认**不联网**：不指定 `--source` 时就是 `not_configured`，只给白话提示；
//! - 所有写入只落在 `--out` 指定的目录（apply / rollback）；check / status 只读；
//! - 退出码见 `--help` 与 `pipeline::exit`；
//! - 不自动更新、不后台常驻：每次运行都是用户/界面显式发起的一次动作。

use huaidj_update_core::keyring::{Keyring, PINNED_PUBLIC_KEYS, PLACEHOLDER_NOTE};
use huaidj_update_core::manifest::{self, Channel};
use huaidj_update_core::pipeline::{self, exit, ApplyOptions, Options, RollbackOptions};
use huaidj_update_core::source::parse_source;
use huaidj_update_core::version::Version;
use huaidj_update_core::{hex_encode, TOOL_VERSION};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = r#"HuaiDJUpdate —— 坏DJ工具箱 更新地基（本地文件源 / 三重校验 / 不静默更新）

用法：
  HuaiDJUpdate <命令> [选项]

命令：
  check      检查更新（只读）：解析清单 → 验证签名 → 版本策略 → 资产在位
  apply      校验并准备安装：下载到 --out/downloads → 三重校验 → 暂存到 --out/install/<版本>
  rollback   回滚到之前已准备的版本（回滚前会重新校验暂存文件）
  status     查看 --out 目录里的更新状态记录
  sign       维护者工具：给清单文件生成 Ed25519 签名（输出到 stdout）
  selftest   内置自检（曲线常量 + RFC 8032 官方测试向量）
  version    显示本工具版本与内置公钥状态

通用选项：
  --source <值>        更新源，默认 not_configured
                       · not_configured = 离线安装，不联网（默认）
                       · 目录           = 本地文件源，入口是目录里的 mixtape.update-manifest.json
                       · 文件路径       = 直接指定本地清单文件（资产相对该文件所在目录）
                       · https://…      = 网络源（本版本一律视为"未配置"，绝不联网）
  --current <版本>     当前产品版本（默认本工具的版本号；界面应传产品真实版本）
  --out <目录>         apply / rollback / status 的工作目录（apply 必填；只会写这个目录）
  --allow-downgrade    显式允许降级安装（默认拒绝降级）
  --channel stable|beta  只接受该渠道的更新
  --deep               check 时也做 SHA-256 全量校验（apply 永远做）
  --pinned-key-hex <hex>  追加一把临时公钥（32 字节十六进制）；仅调试构建或设置
                          HUAIDJ_UPDATE_ALLOW_TEST_KEY=1 时可用（发布构建默认禁止）
  --pinned-key-id <id>    临时公钥的 key_id（默认 dev-test-key）
  --json               输出机器可读 JSON（便于界面/脚本解析）
  -h, --help           显示本帮助

sign 选项：
  --key <hex>          私钥种子（32 字节十六进制；发布流程之外的维护者工具）
  --in <文件>          输入清单文件
  --key-id <id>        签名里的 key_id（默认 dev-test-key）
  --out-file <文件>    把签名后的清单写入该文件（默认输出到 stdout）

退出码：
  0  成功（检查到更新 / 已备好安装包 / 回滚完成）
  1  用法错误          2  更新源不可用（未配置 / 路径不存在 / 清单缺失）
  3  清单不合法        4  签名被拒（缺失 / 未知钥匙 / 不匹配 / 无内置公钥）
  5  资产获取失败      6  资产校验失败（SHA-256 或尺寸不符）
  7  版本策略拒绝（降级 / 渠道 / 最低版本）      10 已是最新版本（不是错误）
  20 内部错误
"#;

struct Parsed {
    command: String,
    flags: Vec<(String, Option<String>)>,
}

fn parse_args() -> Result<Option<Parsed>, String> {
    let mut raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() {
        return Ok(None);
    }
    if raw[0] == "-h" || raw[0] == "--help" {
        return Ok(None);
    }
    let command = raw.remove(0);
    let mut flags = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let a = &raw[i];
        if a == "-h" || a == "--help" {
            return Ok(None);
        }
        if let Some(rest) = a.strip_prefix("--") {
            if let Some((k, v)) = rest.split_once('=') {
                flags.push((k.to_string(), Some(v.to_string())));
            } else {
                let takes_value = !matches!(rest, "allow-downgrade" | "deep" | "json" | "quiet");
                if takes_value && i + 1 < raw.len() && !raw[i + 1].starts_with("--") {
                    flags.push((rest.to_string(), Some(raw[i + 1].clone())));
                    i += 1;
                } else {
                    flags.push((rest.to_string(), None));
                }
            }
        } else {
            return Err(format!("不认识的位置参数：{}", a));
        }
        i += 1;
    }
    Ok(Some(Parsed { command, flags }))
}

impl Parsed {
    fn get(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| v.as_deref())
    }
    fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(k, _)| k == name)
    }
    fn reject_unknown(&self, allowed: &[&str]) -> Result<(), String> {
        for (k, _) in &self.flags {
            if !allowed.contains(&k.as_str()) {
                return Err(format!("不认识的选项：--{}（-h 看用法）", k));
            }
        }
        Ok(())
    }
}

fn allow_test_key() -> bool {
    cfg!(debug_assertions) || std::env::var("HUAIDJ_UPDATE_ALLOW_TEST_KEY").as_deref() == Ok("1")
}

fn build_options(p: &Parsed) -> Result<Options, String> {
    let current = match p.get("current") {
        Some(v) => Version::parse(v).map_err(|e| e.to_string())?,
        None => Version::parse(TOOL_VERSION).map_err(|e| e.to_string())?,
    };
    let mut opts = Options::new(current);
    opts.source = parse_source(p.get("source"));
    opts.allow_downgrade = p.has("allow-downgrade");
    opts.deep = p.has("deep");
    opts.channel = match p.get("channel") {
        None => None,
        Some("stable") => Some(Channel::Stable),
        Some("beta") => Some(Channel::Beta),
        Some(other) => return Err(format!("--channel 只能是 stable 或 beta，实际：{}", other)),
    };
    if let Some(hex) = p.get("pinned-key-hex") {
        if !allow_test_key() {
            return Err(
                "--pinned-key-hex 只允许在调试构建或设置 HUAIDJ_UPDATE_ALLOW_TEST_KEY=1 时使用（发布构建禁止临时公钥）"
                    .to_string(),
            );
        }
        let id = p.get("pinned-key-id").unwrap_or("dev-test-key");
        opts.keyring =
            Some(Keyring::with_extra_key(id, hex).map_err(|e| format!("临时公钥不可用：{}", e))?);
    }
    Ok(opts)
}

fn out_dir(p: &Parsed) -> Result<PathBuf, String> {
    p.get("out")
        .map(PathBuf::from)
        .ok_or_else(|| "本命令需要 --out <目录>（所有写入只会落在该目录）".to_string())
}

fn print_failure(f: &pipeline::Failure, json: bool) {
    if json {
        let v = serde_json::json!({
            "command": "error",
            "status": "refused",
            "exit_code": f.exit_code,
            "kind": f.kind,
            "message_zh": f.message_zh,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    }
    eprintln!("✗ {}", f.message_zh);
    eprintln!("  （退出码 {}，原因代号 {}）", f.exit_code, f.kind);
}

fn print_check(r: &pipeline::CheckReport, json: bool) {
    if json {
        println!("{}", serde_json::to_string_pretty(r).unwrap_or_default());
        return;
    }
    println!("✔ 检查完成：{}", r.summary_zh);
    println!(
        "  当前版本：{}    可用版本：{}    渠道：{}",
        r.current_version, r.available_version, r.channel
    );
    println!("  更新源：{}", r.source_path);
    println!("  签名公钥：{}", r.signature_key_id);
    println!("  发布时间：{}", r.published_at);
    if !r.assets.is_empty() {
        println!("  文件清单：");
        for a in &r.assets {
            let state = if a.present {
                match a.size_on_disk {
                    Some(s) if s == a.size => format!("在位 {} 字节", s),
                    Some(s) => format!("在位但大小不符（{} 字节）", s),
                    None => "在位".to_string(),
                }
            } else {
                "缺失".to_string()
            };
            println!(
                "    · [{}] {}（{} 字节，SHA-256 {}…）→ {}",
                a.kind,
                a.name,
                a.size,
                &a.sha256[..12.min(a.sha256.len())],
                state
            );
        }
    }
    if r.exit_code == exit::ALREADY_UP_TO_DATE {
        println!("  （已是最新版本，无需更新）");
    }
}

fn cmd_check(p: &Parsed) -> Result<i32, pipeline::Failure> {
    let opts = build_options(p).map_err(usage_failure)?;
    let report = pipeline::check(&opts)?;
    print_check(&report, p.has("json"));
    Ok(report.exit_code)
}

fn usage_failure(msg: String) -> pipeline::Failure {
    pipeline::Failure {
        exit_code: exit::USAGE,
        kind: "usage",
        message_zh: msg,
    }
}

fn cmd_apply(p: &Parsed) -> Result<i32, pipeline::Failure> {
    let opts = build_options(p).map_err(usage_failure)?;
    let out = out_dir(p).map_err(usage_failure)?;
    let report = pipeline::apply(&ApplyOptions {
        common: opts,
        out_dir: out,
    })?;
    if p.has("json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!("✔ {}", report.summary_zh);
        println!("  更新源：{}", report.source_path);
        println!("  暂存目录：{}", report.staged_dir);
        println!("  三重校验：");
        for v in &report.verification_zh {
            println!("    · {}", v);
        }
        println!("  下一步：");
        for s in &report.next_steps_zh {
            println!("    · {}", s);
        }
    }
    Ok(report.exit_code)
}

fn cmd_rollback(p: &Parsed) -> Result<i32, pipeline::Failure> {
    let out = out_dir(p).map_err(usage_failure)?;
    let to = match p.get("to") {
        Some(v) => Some(Version::parse(v).map_err(|e| usage_failure(e.to_string()))?),
        None => None,
    };
    let report = pipeline::rollback(&RollbackOptions {
        out_dir: out,
        to_version: to,
    })?;
    if p.has("json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!("✔ {}", report.summary_zh);
        println!("  复验通过的文件：{}", report.verified_files.join("、"));
        println!("  状态记录：{}", report.state_path);
    }
    Ok(report.exit_code)
}

fn cmd_status(p: &Parsed) -> Result<i32, pipeline::Failure> {
    let out = out_dir(p).map_err(usage_failure)?;
    let report = pipeline::status(&out)?;
    if p.has("json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!("{}", report.summary_zh);
        if let Some(state) = &report.state {
            println!("  状态记录：");
            println!(
                "{}",
                serde_json::to_string_pretty(state).unwrap_or_default()
            );
        }
    }
    Ok(report.exit_code)
}

fn cmd_selftest(p: &Parsed) -> i32 {
    match huaidj_update_core::ed25519::self_test() {
        Ok(()) => {
            if p.has("json") {
                println!(
                    "{}",
                    serde_json::json!({"command": "selftest", "status": "ok", "exit_code": 0})
                );
            } else {
                println!("✔ 自检通过：曲线常量正确，RFC 8032 TEST 1/2/3（公钥、签名、验签、篡改拒绝）全部一致。");
            }
            exit::SUCCESS
        }
        Err(e) => {
            if p.has("json") {
                println!(
                    "{}",
                    serde_json::json!({"command": "selftest", "status": "failed", "message_zh": e, "exit_code": exit::INTERNAL})
                );
            }
            eprintln!("✗ 自检失败：{}", e);
            exit::INTERNAL
        }
    }
}

fn cmd_version(p: &Parsed) -> i32 {
    let pinned: Vec<String> = PINNED_PUBLIC_KEYS
        .iter()
        .map(|k| match k.public_key_hex {
            Some(_) => format!("{}（已启用）", k.key_id),
            None => format!("{}（占位，未启用）", k.key_id),
        })
        .collect();
    if p.has("json") {
        println!(
            "{}",
            serde_json::json!({
                "command": "version",
                "tool": "HuaiDJUpdate",
                "tool_version": TOOL_VERSION,
                "schema": huaidj_update_core::SCHEMA_ID,
                "pinned_keys": pinned,
                "update_source_default": "not_configured",
            })
        );
    } else {
        println!(
            "HuaiDJUpdate {}（清单 schema：{}）",
            TOOL_VERSION,
            huaidj_update_core::SCHEMA_ID
        );
        println!("内置公钥：{}", pinned.join("、"));
        if PINNED_PUBLIC_KEYS
            .iter()
            .all(|k| k.public_key_hex.is_none())
        {
            println!("注意：{}", PLACEHOLDER_NOTE);
        }
        println!("默认更新源：not_configured（离线安装；本工具不会主动联网）");
    }
    exit::SUCCESS
}

fn cmd_sign(p: &Parsed) -> Result<i32, pipeline::Failure> {
    let key_hex = p
        .get("key")
        .ok_or_else(|| usage_failure("sign 需要 --key <32 字节十六进制种子>".into()))?;
    let seed_vec = huaidj_update_core::ed25519::hex_decode(key_hex)
        .map_err(|e| usage_failure(format!("--key 不是合法十六进制：{}", e)))?;
    let seed: [u8; 32] = seed_vec
        .as_slice()
        .try_into()
        .map_err(|_| usage_failure("--key 必须是 32 字节（64 位十六进制）".into()))?;
    let input = p
        .get("in")
        .map(PathBuf::from)
        .ok_or_else(|| usage_failure("sign 需要 --in <清单文件>".into()))?;
    let key_id = p.get("key-id").unwrap_or("dev-test-key").to_string();

    let bytes = std::fs::read(&input)
        .map_err(|e| usage_failure(format!("清单文件读不出来（{}）：{}", input.display(), e)))?;
    let parsed = manifest::parse(&bytes).map_err(|e| pipeline::Failure {
        exit_code: exit::MANIFEST_INVALID,
        kind: "manifest_invalid",
        message_zh: e.detail,
    })?;
    let payload = manifest::canonical_payload(&parsed);
    let sig = huaidj_update_core::ed25519::sign(&payload, &seed);

    let mut value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| usage_failure(format!("清单 JSON 解析失败：{}", e)))?;
    value["signature"] = serde_json::json!({
        "alg": "ed25519",
        "key_id": key_id,
        "value": hex_encode(&sig),
    });
    let text = serde_json::to_string_pretty(&value).unwrap_or_default();
    // 自校验：签名后的清单必须能过解析 + 验签
    let check = manifest::parse(text.as_bytes()).map_err(|e| pipeline::Failure {
        exit_code: exit::INTERNAL,
        kind: "sign_output_invalid",
        message_zh: format!("签名后的清单不合法（{}）", e.detail),
    })?;
    let ring = Keyring::with_extra_key(
        &key_id,
        &hex_encode(&huaidj_update_core::ed25519::public_key_from_seed(&seed)),
    )
    .map_err(|e| usage_failure(format!("公钥推导失败：{}", e)))?;
    let verdict = huaidj_update_core::keyring::check_manifest_signature(&check, &ring);
    if !verdict.is_ok() {
        return Err(pipeline::Failure {
            exit_code: exit::INTERNAL,
            kind: "sign_selfcheck_failed",
            message_zh: format!("自校验失败：{}", verdict.reason_zh()),
        });
    }

    match p.get("out-file") {
        Some(f) => {
            std::fs::write(f, text.as_bytes()).map_err(|e| pipeline::Failure {
                exit_code: exit::INTERNAL,
                kind: "sign_write_failed",
                message_zh: format!("写入 {} 失败：{}", f, e),
            })?;
            eprintln!(
                "✔ 已签名并写入 {}（公钥 {}，key_id {}）",
                f,
                hex_encode(&huaidj_update_core::ed25519::public_key_from_seed(&seed)),
                key_id
            );
        }
        None => println!("{}", text),
    }
    Ok(exit::SUCCESS)
}

fn main() -> ExitCode {
    let parsed = match parse_args() {
        Ok(Some(p)) => p,
        Ok(None) => {
            print!("{}", USAGE);
            return ExitCode::from(0);
        }
        Err(e) => {
            eprintln!("✗ {}", e);
            return ExitCode::from(exit::USAGE as u8);
        }
    };

    let result: Result<i32, pipeline::Failure> = match parsed.command.as_str() {
        "check" => parsed
            .reject_unknown(&[
                "source",
                "current",
                "allow-downgrade",
                "channel",
                "deep",
                "pinned-key-hex",
                "pinned-key-id",
                "json",
            ])
            .map_err(usage_failure)
            .and_then(|_| cmd_check(&parsed)),
        "apply" => parsed
            .reject_unknown(&[
                "source",
                "current",
                "out",
                "allow-downgrade",
                "channel",
                "pinned-key-hex",
                "pinned-key-id",
                "json",
            ])
            .map_err(usage_failure)
            .and_then(|_| cmd_apply(&parsed)),
        "rollback" => parsed
            .reject_unknown(&["out", "to", "json"])
            .map_err(usage_failure)
            .and_then(|_| cmd_rollback(&parsed)),
        "status" => parsed
            .reject_unknown(&["out", "json"])
            .map_err(usage_failure)
            .and_then(|_| cmd_status(&parsed)),
        "sign" => parsed
            .reject_unknown(&["key", "in", "key-id", "out-file"])
            .map_err(usage_failure)
            .and_then(|_| cmd_sign(&parsed)),
        "selftest" => {
            return ExitCode::from(cmd_selftest(&parsed) as u8);
        }
        "version" => {
            return ExitCode::from(cmd_version(&parsed) as u8);
        }
        other => {
            eprintln!("✗ 不认识的命令：{}", other);
            print!("{}", USAGE);
            return ExitCode::from(exit::USAGE as u8);
        }
    };

    match result {
        Ok(code) => ExitCode::from(code as u8),
        Err(f) => {
            print_failure(&f, parsed.has("json"));
            ExitCode::from(f.exit_code as u8)
        }
    }
}
