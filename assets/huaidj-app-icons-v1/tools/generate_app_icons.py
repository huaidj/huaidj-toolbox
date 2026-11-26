#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Build the delivered app-icon set (`assets/huaidj-app-icons-v1/ico/*.ico`).

Every product EXE gets one icon from the delivered 坏DJ icon package
(`assets/huaidj-icons-v1`): the delivered dark plate `#080A08` plus one
delivered semantic glyph in its delivered green `#B6FF3B` (the
`interface/svg/selected` colorway), on the same 0.75 footprint the delivered
brand app icons use (mark bbox 32..223 of 256). Frames are the same eight
sizes as the delivered `brand/toolbox/toolbox.ico`: 16/20/24/32/48/64/128/256,
PNG-encoded, in that order.

Frames are rendered natively at their pixel size (no downscaling) with the
ms-playwright Chromium through `tools/rasterize.cjs`; the ICO container is
written by hand so every frame in the file is the exact rasterized PNG —
nothing is re-encoded afterwards.

Usage:
    python tools/generate_app_icons.py            # regenerate ico/ + manifest.json
    python tools/generate_app_icons.py --check    # verify committed files match

Regenerating needs a local playwright install: point HUAIDJ_PLAYWRIGHT_DIR at
`node_modules/playwright` (Chromium executable override:
HUAIDJ_PLAYWRIGHT_CHROMIUM_EXE). --check is fully offline.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
ASSET_DIR = TOOLS.parent
REPO = ASSET_DIR.parent.parent
DELIVERED = REPO / "assets" / "huaidj-icons-v1"
ICO_DIR = ASSET_DIR / "ico"
MANIFEST = ASSET_DIR / "manifest.json"
FRAMES = [16, 20, 24, 32, 48, 64, 128, 256]
PLATE = "#080A08"
GLYPH = "#B6FF3B"
GLYPH_FOOTPRINT = 0.75  # brand app icons: mark bbox 32..223 of 256 = 75 %
PLAYWRIGHT = os.environ.get("HUAIDJ_PLAYWRIGHT_DIR", "")

# bin -> (crate path, delivered glyph id or None for the delivered brand icon)
# None 的条目直接使用交付包里的品牌 ICO（统一入口的身份就是工具箱品牌标记）。
SPEC = [
    dict(bin="HuaiDJToolbox", crate="apps/dj-tools", icon=None,
         glyph_file="brand/toolbox/toolbox.ico",
         rationale="统一入口 = 工具箱品牌标记；直接使用交付 brand/toolbox/toolbox.ico（8 帧 16–256，深底 #080A08 + 绿标 #B6FF3B）。"),
    dict(bin="HuaiDJAudioPrepare", crate="apps/dj-tools", icon="convert",
         rationale="「音频准备」窗口的主任务是转换音乐（卡片 convert）；图标族里 convert = 音频转换。"),
    dict(bin="HuaiDJLibraryOrganize", crate="apps/dj-tools", icon="tag",
         rationale="「曲库整理」窗口主任务是标签与风格（卡片 tag）；图标族里 tag = 标签 / 整理。"),
    dict(bin="HuaiDJLibraryHealth", crate="apps/dj-tools", icon="scan-quality",
         rationale="「曲库体检」窗口主任务是曲库体检（卡片 scan-quality）；图标族里 scan-quality = 扫描音质。"),
    dict(bin="HuaiDJAudioCheck", crate="crates/audio-check-native", icon="waveform",
         rationale="音质检查引擎：逐样本读 PCM 检查（本地 AI 试点与全盘扫描）；图标族里 waveform = 音质检测，与「检查音质」入口一致。"),
    dict(bin="HuaiDJForensics", crate="crates/quality-forensics", icon="scan",
         rationale="音质取证：频谱/位深/时域扫描出证据；图标族里 scan = 扫描（曲库体检组图标）。"),
    dict(bin="HuaiDJBeatgrid", crate="crates/beatgrid", icon="clock",
         rationale="Beatgrid/ANLZ：BPM 与拍位网格（时间轴上的节拍参考）；图标族里 clock = 时间。"),
    dict(bin="HuaiDJComments", crate="crates/comment-blocks", icon="note",
         rationale="把检测/分类结论渲染成备注与 MyTag 文本；图标族里 note = 笔记 / 备注。"),
    dict(bin="HuaiDJEvidence", crate="crates/online-evidence", icon="search",
         rationale="在线证据：向 MusicBrainz/Discogs 查证曲目身份与版本；图标族里 search = 搜索 / 查证。"),
    dict(bin="HuaiDJInventoryPilot", crate="crates/library-inventory", icon="list",
         rationale="只读盘点曲库与歌单，输出清单；图标族里 list = 列表 / 清单。"),
    dict(bin="HuaiDJJobCheck", crate="crates/job-core", icon="check",
         rationale="作业契约校验器（--check-request 通过/失败）；图标族里 check = 完成 / 成功。"),
    dict(bin="HuaiDJLoudnessBalance", crate="crates/loudness-balance", icon="play",
         rationale="响度平衡（EBU R128 分析/渲染/校验）：主题是播放响度与电平；图标族里 play = 播放（音频重放）。"),
    dict(bin="HuaiDJMp3Check", crate="crates/mp3-frames", icon="warning",
         rationale="逐 MP3 帧体检：坏帧/可疑帧报出来；图标族里 warning = 警告 / 发现问题。"),
    dict(bin="HuaiDJPrepare", crate="apps/prepare-cli", icon="start-convert",
         rationale="准备流程的命令行后端（转换/标签/封面/扫描）；图标族里 start-convert = 开始转换 / 开始处理。"),
    dict(bin="HuaiDJSources", crate="crates/source-discovery", icon="folder-discover",
         rationale="自动只读发现安装目录/缓存/下载目录；图标族里 folder-discover = 自动发现文件夹。"),
    dict(bin="HuaiDJStyle", crate="crates/style-classifier", icon="genre",
         rationale="曲风/风格分类器；图标族里 genre = 曲风（与「音乐分类」一致）。"),
    dict(bin="HuaiDJUpdate", crate="crates/update-core", icon="download",
         rationale="更新地基：清单/签名/更新源与更新包；图标族里 download = 下载。"),
    dict(bin="HuaiDJWorkbench", crate="apps/prepare-cli", icon="layers",
         rationale="桌面工作台（多页工作区：引导/整理/曲库会话）；图标族里 layers = 合辑 / 汇总层。"),
    dict(bin="DjSetSafeCopy", crate="crates/safe-copy", icon="backup",
         rationale="按已保存的 SET 计划做安全复制（不覆盖、不删除）；图标族里 backup = 备份。"),
]


def sha256_of(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def compose_svg(glyph_id: str, size: int) -> str:
    """Delivered glyph (24×24 stroke SVG, selected colorway) on the delivered
    dark plate, scaled to the 0.75 footprint the brand app icons use."""
    source = DELIVERED / "interface" / "svg" / "selected" / f"{glyph_id}.svg"
    text = source.read_text(encoding="utf-8")
    inner = text[text.index(">") + 1:text.rindex("</svg>")]
    scale = 64.0 * GLYPH_FOOTPRINT / 24.0  # 2.0 at the 0.75 footprint
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" '
        f'viewBox="0 0 64 64" fill="none" stroke="{GLYPH}" stroke-width="1.75" '
        f'stroke-linecap="round" stroke-linejoin="round">'
        f'<rect width="64" height="64" fill="{PLATE}"/>'
        f'<g transform="translate({8} {8}) scale({scale:g})">{inner}</g></svg>'
    )


def write_ico(frames: list[tuple[int, bytes]], target: Path) -> None:
    """ICO container with PNG frames, in order, no re-encoding."""
    header = struct.pack("<HHH", 0, 1, len(frames))
    offset = 6 + 16 * len(frames)
    entries, blobs = b"", b""
    for size, blob in frames:
        entries += struct.pack(
            "<BBBBHHII", size if size < 256 else 0, size if size < 256 else 0,
            0, 0, 1, 32, len(blob), offset)
        blobs += blob
        offset += len(blob)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(header + entries + blobs)


def ico_frames(path: Path) -> list[tuple[int, bytes]]:
    raw = path.read_bytes()
    reserved, kind, count = struct.unpack_from("<HHH", raw, 0)
    assert reserved == 0 and kind == 1, f"{path} is not an ICO"
    frames = []
    for index in range(count):
        off = 6 + index * 16
        width, height = raw[off], raw[off + 1]
        size = width or 256
        assert (width or 256) == (height or 256), f"{path} frame {index} is not square"
        in_res, data_offset = struct.unpack_from("<II", raw, off + 8)
        frames.append((size, raw[data_offset:data_offset + in_res]))
    return frames


def generate() -> None:
    ICO_DIR.mkdir(parents=True, exist_ok=True)
    scratch = Path(tempfile.mkdtemp(prefix="huaidj-app-icons-"))
    try:
        jobs, glyph_sources = [], {}
        for entry in SPEC:
            glyph = entry["icon"]
            if glyph is None:  # delivered brand icon: copied byte-for-byte
                source = DELIVERED / entry["glyph_file"]
                target = ICO_DIR / f"{entry['bin']}.ico"
                target.write_bytes(source.read_bytes())
                glyph_sources[entry["bin"]] = {
                    "kind": "delivered_brand_icon",
                    "file": f"assets/huaidj-icons-v1/{entry['glyph_file']}",
                    "sha256": sha256_of(source),
                }
                continue
            for size in FRAMES:
                svg = scratch / f"{entry['bin']}-{size}.svg"
                svg.write_text(compose_svg(glyph, size), encoding="utf-8")
                jobs.append({"svg": str(svg), "out": str(scratch / f"{entry['bin']}-{size}.png"),
                             "size": size})
            glyph_sources[entry["bin"]] = {
                "kind": "delivered_glyph_on_delivered_plate",
                "glyph_id": glyph,
                "file": f"assets/huaidj-icons-v1/interface/svg/selected/{glyph}.svg",
                "sha256": sha256_of(DELIVERED / "interface" / "svg" / "selected" / f"{glyph}.svg"),
                "plate": PLATE,
                "glyph_color": GLYPH,
                "footprint": GLYPH_FOOTPRINT,
            }
        job_file = scratch / "jobs.json"
        import os
        if not PLAYWRIGHT or not Path(PLAYWRIGHT).is_dir():
            raise SystemExit(
                "HUAIDJ_PLAYWRIGHT_DIR 未设置或目录不存在：本工具用 ms-playwright Chromium 在原生尺寸"
                "栅格化每个帧（tools/rasterize.cjs）。请先安装 playwright，再把 node_modules/playwright "
                "目录指给该环境变量；Chromium 可执行文件可用 HUAIDJ_PLAYWRIGHT_CHROMIUM_EXE 覆盖。")
        job_spec = {"module": PLAYWRIGHT, "jobs": jobs}
        executable = os.environ.get("HUAIDJ_PLAYWRIGHT_CHROMIUM_EXE")
        if executable:
            job_spec["executable"] = executable
        job_file.write_text(json.dumps(job_spec), encoding="utf-8")
        subprocess.run(["node", str(TOOLS / "rasterize.cjs"), str(job_file)],
                       check=True, cwd=str(REPO))
        for entry in SPEC:
            if entry["icon"] is None:
                continue
            frames = []
            for size in FRAMES:
                png = (scratch / f"{entry['bin']}-{size}.png").read_bytes()
                assert png[:8] == b"\x89PNG\r\n\x1a\n", f"{entry['bin']} frame {size} is not PNG"
                frames.append((size, png))
            write_ico(frames, ICO_DIR / f"{entry['bin']}.ico")
    finally:
        shutil.rmtree(scratch, ignore_errors=True)

    manifest = {
        "schema": "mixtape.huaidj-app-icons.v1",
        "package": "assets/huaidj-app-icons-v1",
        "source_package": "assets/huaidj-icons-v1",
        "source_package_version": "1.0.0",
        "frames": FRAMES,
        "frame_encoding": "PNG",
        "plate_color": PLATE,
        "glyph_color": GLYPH,
        "glyph_footprint": GLYPH_FOOTPRINT,
        "generator": "assets/huaidj-app-icons-v1/tools/generate_app_icons.py (Chromium raster + hand-written ICO container)",
        "icons": [],
    }
    for entry in SPEC:
        ico = ICO_DIR / f"{entry['bin']}.ico"
        frames = ico_frames(ico)
        manifest["icons"].append({
            "bin": entry["bin"],
            "crate": entry["crate"],
            "icon_id": entry["icon"] if entry["icon"] else "brand-toolbox",
            "rationale_zh": entry["rationale"],
            "ico": f"assets/huaidj-app-icons-v1/ico/{entry['bin']}.ico",
            "ico_sha256": sha256_of(ico),
            "ico_bytes": ico.stat().st_size,
            "frames": [{"size": size, "sha256": hashlib.sha256(blob).hexdigest(),
                        "bytes": len(blob)} for size, blob in frames],
            "source": glyph_sources[entry["bin"]],
        })
    MANIFEST.write_text(json.dumps(manifest, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"wrote {len(SPEC)} ICOs into {ICO_DIR} and {MANIFEST.name}")
    for row in manifest["icons"]:
        sizes = ",".join(str(f["size"]) for f in row["frames"])
        print(f"  {row['bin']:22s} <- {row['icon_id']:14s} frames[{len(row['frames'])}]: {sizes}")


def check() -> int:
    """Verify the committed files match the manifest (no Chromium needed)."""
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    problems = []
    if [entry["bin"] for entry in SPEC] != [row["bin"] for row in manifest["icons"]]:
        problems.append("manifest bin order differs from SPEC")
    for row in manifest["icons"]:
        ico = REPO / row["ico"]
        if not ico.is_file():
            problems.append(f"{row['ico']}: missing")
            continue
        if sha256_of(ico) != row["ico_sha256"]:
            problems.append(f"{row['ico']}: sha256 differs from manifest")
        frames = ico_frames(ico)
        if [size for size, _ in frames] != [f["size"] for f in row["frames"]]:
            problems.append(f"{row['ico']}: frame sizes differ from manifest")
        for (size, blob), recorded in zip(frames, row["frames"]):
            if hashlib.sha256(blob).hexdigest() != recorded["sha256"]:
                problems.append(f"{row['ico']}: frame {size} bytes differ")
            if blob[:8] != b"\x89PNG\r\n\x1a\n":
                problems.append(f"{row['ico']}: frame {size} is not PNG")
        source = REPO / row["source"]["file"]
        if row["source"]["kind"] != "delivered_brand_icon" and sha256_of(source) != row["source"]["sha256"]:
            problems.append(f"{row['ico']}: delivered glyph {row['source']['file']} changed")
    if problems:
        print("\n".join(problems))
        return 1
    print(f"OK: {len(manifest['icons'])} ICOs match {MANIFEST.name} "
          f"(frames {manifest['frames']})")
    return 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true",
                       help="verify committed ICOs against the manifest (offline, no Chromium)")
    args = parser.parse_args()
    sys.exit(check() if args.check else (generate() or 0))
