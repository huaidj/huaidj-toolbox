# huaidj-audio-prepare

`HuaiDJPrepare` 与三个工具前端共用的音频准备实现：`audio plan/preview`、`audio prepare`、
`audio apply-plan`、`audio edit(-plan)`、`audio status`、`audio backfill-*`、`health scan`
与取消/恢复。请求、工具、来源全部按 SHA 与文件身份钉住；输出只落在新目录。

## `audio prepare` 的 owned-workdir 契约（Q24/M1）

命令行路径**不做隐式暂存**——源文件必须自己先进自有工作目录：

- `--request` 的 JSON、`--tools` 的 JSON、以及请求内的**每个源文件**都必须位于
  进程工作目录（= owned workdir）之下；`--tools`/`--request` 亦不可位于 `--out` 之内；
- `--out` 必须是该工作目录下的**新子目录**（不得等于工作目录、不得已存在）；
- 违反时 exit 2 `invalid_request`，detail 为
  `path_outside_owned_workdir_or_inside_run` 或 `out_must_be_new_owned_child`
  （`crates/audio-prepare/src/native_prepare.rs` 的 `scoped()` / 出参检查；错误码与措辞保持不变）；
- 用户文件在工作目录之外时，先逐字节复制进工作目录并核对 SHA 再引用；`guided prepare`
  已内建该暂存（`apps/prepare-cli/src/user_audio.rs`），CLI 层请照做；
- 机器可读版契约在 `audio capabilities --json` 的 `owned_workdir` 对象里。

## 部署布局注意（Q24/M4/M5）

- `guided *` 与 `tools init` 在 **EXE 旁**查找 `tool-template.json`（打包式运行时布局）；
  原始 cargo `release/` 目录没有该文件，会得到显式 `tool_template_missing` 错误（exit 2）。
  可用 `MIXTAPE_TOOL_TEMPLATE=<绝对路径>` 指向打包模板，工具相对路径按模板所在目录解析；
  模板里的扫描器对仍必须在该构建的编译白名单内（`untrusted_scanner_manifest_pair`）。
- `Lease`/`ordinary()` 要求普通**单链接**文件（`NumberOfLinks == 1`）：硬链接部署
  （`mklink /H`、硬链接组装）会被拒 `ordinary_single_link_file_required`；打包/分发请用真实复制。

## 退出码

`0` 完成；`2` 无效请求（CLI/选项、JSON 语法/字段、schema/preset/路径与作用域）；`3` IO/不安全
文件/协议/依赖失败；`4` 部分完成或冲突；`5` 取消。逐命令细节见 `audio capabilities --json` 的
`exits` 字段。
