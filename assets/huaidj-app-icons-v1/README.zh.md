# 坏DJ 应用图标 v1（产品 EXE 用）

**用途**：给 19 个产品 EXE 提供同一套官方 EXE 图标（Windows 资源组 100 = 快捷方式/资源管理器，200 = 深色标题栏）。

**来源与做法（不改绘制）**

- 底板：交付品牌应用图标同一块深色板 `#080A08`（`assets/huaidj-icons-v1/brand/*/*_app.svg` 的矩形）；
- 图形：交付语义图标包的 `interface/svg/selected/<id>.svg` 原样内嵌（绿 `#B6FF3B`、线宽与几何不改）；
- 位置：与交付品牌应用图标一致——图形占画布 75%（`brand/toolbox/toolbox_app_256.png` 实测 bbox 32..223 / 256），居中；16/20 档同样 75–80%（与交付 PNG 各档一致）；
- 帧：16 / 20 / 24 / 32 / 48 / 64 / 128 / 256，PNG 编码（与交付 `brand/toolbox/toolbox.ico` 完全相同的档位与编码）；每档按目标像素**原生栅格化**（Chromium，`tools/rasterize.cjs`），不缩放大图；
- 唯一例外：`HuaiDJToolbox.ico` 是交付 `brand/toolbox/toolbox.ico` 的**逐字节副本**（统一入口的身份就是工具箱品牌标记）。

**工具 → 图标 对应表（19 个 EXE）**：见 `manifest.json` 的 `icons[].rationale_zh`（逐条理由），速览：

| EXE | 图标 | | EXE | 图标 |
|---|---|---|---|---|
| HuaiDJToolbox | 品牌 toolbox.ico | | HuaiDJInventoryPilot | list |
| HuaiDJAudioPrepare | convert | | HuaiDJJobCheck | check |
| HuaiDJLibraryOrganize | tag | | HuaiDJLoudnessBalance | play |
| HuaiDJLibraryHealth | scan-quality | | HuaiDJMp3Check | warning |
| HuaiDJAudioCheck | waveform | | HuaiDJPrepare | start-convert |
| HuaiDJForensics | scan | | HuaiDJSources | folder-discover |
| HuaiDJBeatgrid | clock | | HuaiDJStyle | genre |
| HuaiDJComments | note | | HuaiDJUpdate | download |
| HuaiDJEvidence | search | | HuaiDJWorkbench | layers |
| | | | DjSetSafeCopy | backup |

**重生成 / 校验**

```bash
python tools/generate_app_icons.py            # 重画全部 ICO + manifest.json（需要 Chromium，见 script 顶部）
python tools/generate_app_icons.py --check    # 离线校验：提交的 ICO 与 manifest 逐字节一致（不需要 Chromium）
cargo test -p huaidj-app-icon-resources       # 同一校验的仓库测试版
```

`manifest.json` 记录每个 ICO 的 sha256、每帧 sha256、以及图形源文件（交付 SVG）的 sha256——任一环节字节漂移都会被 `--check`/测试挡住。

**说明（如实）**：本包的栅格化由 Chromium 完成，与交付 PNG（16…72 档，设计方栅格化）在抗锯齿细节上可能逐像素不同（几何/配色/占位一致）；EXE 内不重编码，`build.rs` 把本目录的 ICO 原样经 `rc.exe` 嵌入。
