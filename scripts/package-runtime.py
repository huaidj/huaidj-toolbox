#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Assemble a hash-bound local DJ runtime; no publication or user-data migration."""
import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import shutil
import sys

PRODUCTS = ('HuaiDJAudioPrepare.exe', 'HuaiDJLibraryOrganize.exe',
            'HuaiDJLibraryHealth.exe', 'HuaiDJToolbox.exe', 'HuaiDJPrepare.exe',
            'HuaiDJAudioCheck.exe', 'HuaiDJStyle.exe')
LEGAL = ('LICENSE', 'NOTICE', 'CONTRIBUTING.md', 'OPEN_SOURCE.zh.md',
         'THIRD_PARTY_NOTICES.md', 'THIRD_PARTY_DEPENDENCIES.json', 'THIRD_PARTY_LICENSES.txt')
CONVERSION_SHA = '560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3'
CURATOR_MANIFEST_SHA = '8f0bd66a2dba3a0c328b4745c97040ed754fa586d33aad97ce0f977178b096ee'
CURATOR_ARCHIVES = {
    'MixtapeCurator-0.3.4-source.zip': '87be55c3eef29485d354d2ca5c859d768dc3e6a79be35bb6992ba0705c090af0',
    'MixtapeCurator-0.3.4-dependencies-source.zip': 'bb3b051ff76a1fc66553c823bc9b49ec802fc700c3d62edaa3b4a598d71ba0a5',
}

def fact(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(block)
    return {'path': str(path), 'sha256': digest.hexdigest(), 'bytes': path.stat().st_size}

def require(condition, message):
    if not condition:
        raise ValueError(message)

def read(path):
    return json.loads(path.read_text(encoding='utf-8-sig'))

def pinned(item):
    path = Path(item['path'])
    require(path.is_absolute() and path.is_file(), 'Pinned input must be an existing absolute file')
    actual = fact(path)
    require(actual['sha256'] == item['sha256'] and actual['bytes'] == item['bytes'], 'Pinned input changed')
    return path

def contained(root, name):
    relative = PurePosixPath(name)
    require(not relative.is_absolute() and bool(relative.parts)
            and all(part not in ('.', '..') and ':' not in part and '\\' not in part for part in relative.parts),
            'Unsafe source member')
    path = root.joinpath(*relative.parts)
    require(path.resolve().is_relative_to(root), 'Source member escapes its draft')
    return path

def json_new(path, value):
    with path.open('x', encoding='utf-8') as stream:
        json.dump(value, stream, ensure_ascii=False, indent=2)
        stream.write('\n')

def copy_pinned(source, target, expected):
    before = fact(source)
    require(before['sha256'] == expected['sha256'] and before['bytes'] == expected['bytes'],
            'Selected input changed before copy')
    shutil.copyfile(source, target)
    after = fact(target)
    require(after['sha256'] == expected['sha256'] and after['bytes'] == expected['bytes'],
            'Copied package member differs from its selected input')
    return after

def assemble(args):
    require(args.out.is_absolute() and args.receipt.is_absolute(), 'Output and receipt must be absolute')
    source = args.source_draft.resolve(strict=True)
    media = args.media_root.resolve(strict=True)
    output = args.out.resolve()
    receipt = args.receipt.resolve()
    require(not output.exists() and output.parent.is_dir(), 'Package target must be new with an existing parent')
    require(not receipt.exists() and receipt.parent.is_dir(), 'Receipt must be new with an existing parent')
    require(not receipt.is_relative_to(output), 'Receipt belongs outside the package')
    require(not output.is_relative_to(source) and not output.is_relative_to(media), 'Package output overlaps an input directory')
    require(output != Path(output.anchor), 'Package target cannot be a drive root')
    build_path = args.build_receipt.resolve(strict=True)
    require(fact(build_path)['sha256'] == args.build_receipt_sha256, 'Build receipt SHA does not match')
    build = read(build_path)
    require(build['schema'] == 'mixtape.public-build.v1' and build['status'] == 'CARGO_SUCCEEDED'
            and build['operation'] == 'Build' and build['scanner_binding'] == 'EXACT_COMPILE_TIME_PAIR',
            'A successful complete source-bound build is required')
    require(Path(build['source']).resolve(strict=True) == source, 'Build and source draft differ')
    require(not output.is_relative_to(Path(build['target']).resolve()), 'Package output overlaps the Cargo target')
    source_manifest_path = source / 'SOURCE_MANIFEST.json'
    require(fact(source_manifest_path)['sha256'] == args.source_manifest_sha256, 'Source manifest SHA does not match')
    source_manifest = read(source_manifest_path)
    require(source_manifest['schema'] == 'mixtape.public-source-draft.v1'
            and source_manifest['license'] == 'GPL-3.0-or-later', 'Unsupported source draft contract')
    source_items = {}
    input_pins = {}
    for item in source_manifest['files']:
        require(item['path'] not in source_items, 'Duplicate source member')
        path = contained(source, item['path'])
        actual = fact(path)
        require(actual['sha256'] == item['sha256'] and actual['bytes'] == item['bytes'], 'Source draft member changed')
        source_items[item['path']] = path
        input_pins[path] = item
    require(fact(source / 'Cargo.lock')['sha256'] == build['cargo_lock']['sha256']
            and fact(source / 'Cargo.toml')['sha256'] == build['manifest']['sha256'], 'Build inputs changed')
    products = {}
    for item in build['artifacts']:
        path = pinned(item)
        require(path.name in PRODUCTS and path.name not in products, 'Unknown or duplicate product artifact')
        products[path.name] = path
        input_pins[path] = item
    require(set(products) == set(PRODUCTS), 'All six frozen artifacts are required')
    scanner_manifest = pinned(build['scanner_manifest'])
    input_pins[scanner_manifest] = build['scanner_manifest']
    scanner = read(scanner_manifest)
    scanner_fact = fact(products['HuaiDJAudioCheck.exe'])
    require(scanner['schema'] == 'urn:mixtape:audio-check:package:1'
            and scanner['version'] == '0.3.5-formats.2'
            and scanner['exe_sha256'] == scanner_fact['sha256']
            and scanner['exe_size_bytes'] == scanner_fact['bytes']
            and build['source_built_scanner']['sha256'] == scanner_fact['sha256'], 'Scanner pair does not match this build')
    tools_path = pinned(build['scanner_tools_manifest'])
    require(tools_path.resolve() == (source / 'crates/audio-check-native/TOOLS_MANIFEST.json').resolve(), 'Scanner media contract differs from its source')
    media_contract = read(tools_path)
    require(media_contract['schema'] == 'urn:mixtape:audio-check:tools:1', 'Unsupported media contract')
    conversion = media / 'tools/conversion/ffmpeg.exe'
    scan_ffmpeg = media / 'tools/scan/ffmpeg.exe'
    scan_ffprobe = media / 'tools/scan/ffprobe.exe'
    conversion_pin = fact(conversion)
    require(conversion_pin['sha256'] == CONVERSION_SHA, 'Conversion FFmpeg differs from the current native contract')
    input_pins[conversion] = conversion_pin
    for path, role in [(scan_ffmpeg, 'ffmpeg'), (scan_ffprobe, 'ffprobe')]:
        actual = fact(path)
        require(actual['sha256'] == media_contract[role]['sha256']
                and actual['bytes'] == media_contract[role]['size_bytes'], 'Scan media differs from the scanner contract')
        input_pins[path] = {'sha256': media_contract[role]['sha256'], 'bytes': media_contract[role]['size_bytes']}
    registry = None
    if args.library_registry_root is not None:
        require(args.library_registry_root.is_absolute(), 'Existing registry root must be absolute')
        # Keep the declared absolute identity used by existing records. A
        # directory junction's physical path is only used to check overlap;
        # silently substituting that path can invalidate old scoped records.
        registry = args.library_registry_root
        require(registry.is_dir(), 'Existing registry root is not a directory')
        physical_registry = registry.resolve(strict=True)
        require(not physical_registry.is_relative_to(output) and not output.is_relative_to(physical_registry), 'Existing registry and new package overlap')
    copies = {name: path for name, path in products.items() if name != 'HuaiDJAudioCheck.exe'}
    copies.update({'tools/scanner/HuaiDJAudioCheck.exe': products['HuaiDJAudioCheck.exe'],
                   'tools/scanner/PACKAGE_MANIFEST.json': scanner_manifest,
                   'tools/conversion/ffmpeg.exe': conversion,
                   'tools/scan/ffmpeg.exe': scan_ffmpeg,
                   'tools/scan/ffprobe.exe': scan_ffprobe})
    for name in LEGAL:
        require(name in source_items, 'Required legal file missing')
        copies[name] = source_items[name]
    for name, path in source_items.items():
        if name.startswith('LICENSES/') or name.startswith('third_party/dj-audio-bridge/licenses/') or name in {
                'third_party/dj-audio-bridge/docs/UPSTREAM_MANIFEST.json',
                'third_party/dj-audio-bridge/docs/INTEGRATION_HANDOFF.md'}:
            copies[name] = path
    copies['FRONTEND_README.zh.md'] = source_items['apps/dj-tools/README.zh.md']
    require(args.style_assets is not None, 'The classifier requires the exact bundled offline assets')
    style_manifest = pinned({'path': str(args.style_assets), **fact(args.style_assets)})
    style_assets = read(style_manifest)
    require(style_assets['schema'] == 'mixtape.style-package-inputs.v1', 'Unsupported style asset input manifest')
    approved = {'models/style/audio-model.onnx': 'db3d1336ad0173765fd8efbe281511c3f004f5f39d3427a71491a944f9389b0e',
                'models/style/text-vectors.json': '833e416e25e1af339d8bfc85797496547036fe8adb40055c0c24fe4b53b87a4d',
                'models/style/onnxruntime.dll': 'c7151fd9844ad7c7d18525f1177e9ef62d91e4a6ac3583d0be700554a2b2b1d6'}
    required = set(approved) | {'models/style/Apache-2.0.txt', 'models/style/LAION-larger-clap-music-MODEL_CARD.md',
                               'models/style/onnxruntime-1.22.1/LICENSE', 'models/style/onnxruntime-1.22.1/ThirdPartyNotices.txt',
                               'models/style/NOTICE', 'models/style/ASSET_PROVENANCE.json'}
    require({item['relative_path'] for item in style_assets['files']} == required and len(style_assets['files']) == len(required), 'Style resources/notices incomplete or duplicate')
    for item in style_assets['files']:
        path = pinned(item);name = item['relative_path']
        if name in approved: require(item['sha256'] == approved[name], 'Style asset differs from the compiled classifier')
        require(name not in copies, 'Duplicate style resource');copies[name] = path;input_pins[path] = item
    input_pins[style_manifest] = fact(style_manifest)
    curator = None
    if args.curator_delivery is not None:
        delivery = args.curator_delivery.resolve(strict=True)
        require(not output.is_relative_to(delivery), 'Package output overlaps the Curator delivery')
        runtime = delivery / 'MixtapeCurator-0.3.4'
        manifest_path = runtime / 'PACKAGE_MANIFEST.json'
        manifest_pin = fact(manifest_path)
        require(manifest_pin['sha256'] == CURATOR_MANIFEST_SHA, 'Curator manifest differs from the compiled bridge')
        manifest = read(manifest_path)
        require(manifest['version'] == '0.3.4' and manifest['license'] == 'GPL-3.0-or-later'
                and manifest['external_assets_bundled'] is False, 'Curator assets or license contract changed')
        for item in manifest['files']:
            path = contained(runtime, item['path'])
            actual = fact(path)
            require(actual['sha256'] == item['sha256'] and actual['bytes'] == item['bytes'], 'Curator member changed')
            name = 'tools/curator/' + item['path']
            require(name not in copies, 'Duplicate Curator member')
            copies[name] = path
            input_pins[path] = item
        copies['tools/curator/PACKAGE_MANIFEST.json'] = manifest_path
        input_pins[manifest_path] = manifest_pin
        for name, sha in CURATOR_ARCHIVES.items():
            path = delivery / name
            actual = fact(path)
            require(actual['sha256'] == sha, 'Corresponding Curator source archive changed')
            copies['tools/curator/source/' + name] = path
            input_pins[path] = actual
        curator = {'version': '0.3.4', 'runtime_manifest_sha256': CURATOR_MANIFEST_SHA,
                   'corresponding_source_included': True, 'external_model_assets_bundled': False,
                   'native_GUI_launched': False, 'bridge': 'measured stars/notes and explicit field adoption; no live database writer'}
    config = {'schema': 'mixtape.frontend-runtime.v1',
              'backend_sha256': input_pins[products['HuaiDJPrepare.exe']]['sha256'],
              'data_directory': 'HuaiDJ-Work'}
    if registry is not None:
        config['library_registry_root'] = str(registry)
        config['note'] = 'LOCAL PRIVATE CONFIG: associate existing reviews without copying/resetting data; not for publication.'
    def tool(name, version=None):
        return {'path': name, 'version': version, 'sha256': input_pins[copies[name]]['sha256']}
    template = {'schema': 'mixtape.audio-prepare-tools.v2',
                'conversion_ffmpeg': tool('tools/conversion/ffmpeg.exe'),
                # Scanner version is checked through the compiled manifest pair;
                # Tool.version requests -version, unsupported by scanner/JSON.
                'scanner': tool('tools/scanner/HuaiDJAudioCheck.exe'),
                'scanner_manifest': tool('tools/scanner/PACKAGE_MANIFEST.json'),
                'scan_ffmpeg': tool('tools/scan/ffmpeg.exe', media_contract['ffmpeg']['version']),
                'scan_ffprobe': tool('tools/scan/ffprobe.exe', media_contract['ffprobe']['version'])}
    record = {'schema': 'mixtape.runtime-package-receipt.v1', 'status': 'PLAN_VERIFIED',
              'assembler': fact(Path(__file__).resolve()),
              'package': str(output), 'build_receipt': fact(build_path),
              'source_manifest': fact(source_manifest_path), 'product_count': len(PRODUCTS),
              'private_registry_association': registry is not None, 'registry_copied': False,
              'public_redistribution_cleared': False, 'published': False,
              'production_accepted': False, 'native_window_created': False,
              'curator_component': curator}
    if args.plan_only:
        record['data_created'] = False
        json_new(receipt, record)
        return record
    output.mkdir()
    members = []
    for name, path in sorted(copies.items()):
        target = contained(output, name)
        target.parent.mkdir(parents=True, exist_ok=True)
        after = copy_pinned(path, target, input_pins[path])
        members.append({'relative_path': name, 'sha256': after['sha256'], 'bytes': after['bytes']})
    json_new(output / 'frontend-runtime.json', config)
    json_new(output / 'tool-template.json', template)
    quickstart = '''# 坏DJ工具箱 本地测试版

完整解压到本地数据盘后，打开需要的工具：

- 统一入口：`HuaiDJToolbox.exe`，一个窗口从左栏进入下面所有能力；其中「入库 rekordbox」「音乐分类」还没做好，点进去会说明计划，不会改动曲库。
- 音频准备：`HuaiDJAudioPrepare.exe`，添加歌曲并转换、检查音质或补全封面。
- 曲库体检：`HuaiDJLibraryHealth.exe`，自动读取 rekordbox，再选择要检查的歌单。
- 曲库整理：`HuaiDJLibraryOrganize.exe`，自动读取歌单后离线分析风格，确认候选并保存审阅记录；也可分析星级与备注。分类缓存会保留已完成音乐，缺失文件单独提示。星级与备注应用/撤销需完整 Curator 组件和明确确认；风格选择当前仅保存，不自动改标签或正式曲库。

不要单独移动或替换 EXE，工具和配置需放在一起。处理会生成新副本，原文件保留。运行记录位于同目录 `HuaiDJ-Work`；有既有检查记录关联时，继续使用原记录，不复制或清空。正式资料库和 USB 不会因为打开这个包而获得写入授权。

详细功能见 `FRONTEND_README.zh.md`；协议与第三方说明可在三个工具的“关于 坏DJ工具箱”离线查看。GPL-3.0-or-later 正文在 `LICENSE`，完整通知随包提供。

本包是当前主机的本地候选，不代表朋友机器、全部真实客户端、设备或生产验收。WAV 内有图片不能当作 Windows/rekordbox 已显示封面。精确媒体工具对应源码、历史素材范围与全部公开发布审查仍需完成，不能将这个本地包直接作为已获公开分发验收的 GitHub Release。
'''
    with (output / 'README.zh.md').open('x', encoding='utf-8') as stream:
        stream.write(quickstart)
    agent = '''# 坏DJ工具箱 runtime CLI

Frontends support `--describe-ui --json`, read-only `--check-runtime --json`,
`--export-ui ABS_NEW_HTML --json`, and `--run-actions ABS_REQUEST --json`.
No arguments opens a native window. Preflight does not prove media, GUI or write access.

Headless requests: schema `mixtape.dj-headless-actions.v1`, exact backend path
and SHA, owned `state_root`, and typed `actions` (at most 32). Exit 0 means
action reports were returned: inspect status, remaining items and output facts.
Use `set_key` only for explicitly supplied files; do not print credentials.

`HuaiDJPrepare.exe tools init ABS_EXISTING_OWNED_ROOT ABS_NEW_TOOLS_JSON --json`
verifies package-relative tools and writes only the requested new JSON.
`HuaiDJAudioCheck.exe --check-install --tools-dir ABS_SCAN_TOOLS_DIR` verifies
its exact sibling PACKAGE_MANIFEST.json and media contract; it does not scan music.
Use the scanner under tools/scanner. Frontend runtime data and existing registry
association are distinct; do not reset user reviews or copy private registry into a public package.

Style actions: `suggestions` with selected `playlist` or null uses the bundled
offline model and immutable per-audio cache. `review_styles` accepts the exact
`analysis_sha256` and chosen `{id, class_name}` candidates; it saves human review
without changing the library or asserting a verified recording source.
`HuaiDJStyle.exe REQUEST NEW_REPORT` is the independently buildable equivalent
core CLI with JSON progress lines. See source crates/style-classifier/README.md.

Organization actions: `analyze_organization` with the selected `playlist` or null,
then `review_organization` with the returned `plan_sha256` and `accepted` entries
of `{id, field}`. Only `Rating` and `Commnt` from that exact measured preview can
be selected. The bridge calls the pinned Curator CLI, not its separate GUI or
live writer. Analysis is DSP-only, offline and does not load model assets.
The optional Curator component carries its complete GPL runtime notices plus
the exact corresponding source and dependency/native-source archives.

Use controlled outputs. Source authenticity stays unknown unless separately
established. A picture readback does not prove player display. CLI subprocesses
run without console windows. This package does not grant original library/USB
writes or publication authority. See FRONTEND_README.zh.md for current actions.
'''
    with (output / 'AGENT_USAGE.md').open('x', encoding='utf-8') as stream:
        stream.write(agent)
    for name in ['frontend-runtime.json', 'tool-template.json', 'README.zh.md', 'AGENT_USAGE.md']:
        item = fact(output / name)
        members.append({'relative_path': name, 'sha256': item['sha256'], 'bytes': item['bytes']})
    package_manifest = {'schema': 'mixtape.source-built-runtime.v1',
                        'version': args.version, 'files': sorted(members, key=lambda item: item['relative_path']),
                        'source_manifest_sha256': args.source_manifest_sha256,
                        'build_receipt_sha256': args.build_receipt_sha256,
                        'curator_component': curator,
                        'style_component': {'model_revision': 'a0b4534a14f58e20944452dff00a22a06ce629d1', 'model_declared_license': 'Apache-2.0', 'offline': True, 'source_confidence': 'unknown', 'classification_accuracy_accepted': False},
                        'private_registry_association': registry is not None, 'registry_copied': False,
                        'public_redistribution_cleared': False, 'native_WebView2_UAT': 'NOT_RUN',
                        'friend_machine_UAT': 'NOT_RUN', 'whole_product_accepted': False}
    require(fact(build_path)['sha256'] == args.build_receipt_sha256
            and fact(source_manifest_path)['sha256'] == args.source_manifest_sha256,
            'Build or source receipt changed during assembly')
    json_new(output / 'PACKAGE_MANIFEST.json', package_manifest)
    require(not (output / 'HuaiDJ-Work').exists(), 'Packaging must not create runtime state')
    record.update(status='LOCAL_PACKAGE_ASSEMBLED_HASH_VERIFIED', data_created=True,
                  manifest=fact(output / 'PACKAGE_MANIFEST.json'), members=len(members),
                  frontend_configuration=fact(output / 'frontend-runtime.json'),
                  tool_template=fact(output / 'tool-template.json'), source_write=False, original_write=False)
    json_new(receipt, record)
    return record

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build-receipt', type=Path, required=True)
    parser.add_argument('--build-receipt-sha256', required=True)
    parser.add_argument('--source-draft', type=Path, required=True)
    parser.add_argument('--source-manifest-sha256', required=True)
    parser.add_argument('--media-root', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--receipt', type=Path, required=True)
    parser.add_argument('--library-registry-root', type=Path)
    parser.add_argument('--curator-delivery', type=Path,
                        help='Optional exact sealed 0.3.4 delivery, including both corresponding-source archives')
    parser.add_argument('--version', default='0.1.6-source-built.1')
    parser.add_argument('--style-assets', type=Path, help='Hash-bound model, runtime and full-notice input manifest')
    parser.add_argument('--plan-only', action='store_true')
    args = parser.parse_args()
    try:
        result = assemble(args)
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(json.dumps({'schema': 'mixtape.runtime-package-receipt.v1', 'status': 'REFUSED',
                          'error': str(error), 'native_window_created': False,
                          'published': False, 'production_accepted': False}), file=sys.stdout)
        return 3
    print(json.dumps(result, ensure_ascii=False))
    return 0

if __name__ == '__main__':
    raise SystemExit(main())
