# huaidj-library-organize

`library organize` / `library owned` / `library import-set` 的共享实现（`HuaiDJPrepare`
分发）。import-set 把 SHA 绑定的批量运行收拢成「一个歌单一个目录 + 入库器读取的
`import-manifest.json`」；`apply` 只写 manifest_root 之内，原库/rekordbox 只读。

## `library import-set plan` 的目录范围（Q24/M6）

- `NEW_PLAN_DIR` 必须是 `manifest_root` **之内**、且不是 `manifest_root` 本身的新目录
  （`crates/library-organize/src/import_set.rs` 的 `import_set_plan_scope`，exit 2）；
- usage 与 `library capabilities --json` 的 `plan_directory` 字段均已写明。

## plan 的只读复用预判（Q24/M7）

`plan` 除 `plan.json` 外写出 **`reuse-precheck.json`**（schema
`mixtape.import-set-reuse-precheck.v1`，`basis=read_only_precheck`），stdout 摘要里也有
`reuse_precheck`（含每个歌单的 counts）。它是**写库前的核对口径**：

- 与 `apply` 的发布判据**共用同一 `target_state` 函数**，不是第二套逻辑；
- `new` = apply 将复制；`reuse_exact` = 目标字节相同将复用；`reuse_embed_pending` =
  目标存在且计划嵌图，apply 仍会先做解码等值与嵌图核对再复用；`conflict` = apply 会拒绝；
- 只读：不写库、不复制目标、不解码媒体、不读数据库（`media_decode=false`、三写开关 false）；
- `plan.json` 的字节与旧版完全一致（预判在单独文档里），`apply` 的 plan 重放比较不受影响；
- 用途：写库前核对「新建/复用」口径（用户硬要求：歌单数字严格对应，例如 97+47=144）。

## 退出码

`0` 完成；`2` 无效请求（含 `import_set_plan_scope`）；`4` 部分完成；`5` 取消。
