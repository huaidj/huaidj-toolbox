# huaidj-cover-workflow

`HuaiDJPrepare covers recover scan|plan|preview` 的实现（`apps/prepare-cli/src/app_cli.rs`
与 `crates/audio-prepare` 分发到这里；`apply` 在读取任何输入前拒绝：`unsupported_backend`）。

## 输入范围：scan 仅支持 NCM（Q24/M3）

- `scan` 走 `inspect_path → inspect_ncm`（`crates/identity-cover/src/source_index.rs`），
  非 NCM 源一律 `invalid_magic` 被拒（`status=scan_needs_attention`，exit 2）；
- 普通 wav/mp3/flac 的封面清点/恢复走 **`guided file-covers`**（`apps/prepare-cli/src/guided_file_cover.rs`），
  本次链路已实测可用；
- 能力声明 `capabilities --json` 的 `scan_input` 字段同样写明该范围。

## 参数与退出码（Q24/M2）

- 成对参数：`scan --request/--out/--cancel-file`；`plan` 另有 `--scan/--library-snapshot/
  --lineage-request/--target-probe-request`；`preview --plan/--out/--cancel-file`；
- 这些子命令本来就只输出 JSON，**末尾的 `--json` 被接受并忽略**（家族惯例）；
- 用法类错误（`unsupported_command`、`unsupported_backend`、`invalid_arguments`、
  `unknown_or_duplicate_flag`、`missing_flag`）**exit 2**（与
  `library-organize`/`purchase-budget`/`audio prepare` 的家族约定一致）；
  exit 3 保留给输入文档与输出 IO 类错误（如 `invalid_schema_or_json`、`output_*`）；
- 其余：exit 2 = 有待审/未解决；exit 4 = 冲突或内容变化；exit 130 = 取消。
