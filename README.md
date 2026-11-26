# HuaiDJ Toolbox desktop source preview

[繁體中文](README.zh-TW.md) · [Build instructions](BUILDING.md) · [Verified newer CLI components](https://github.com/huaidj/huaidj-toolbox-components)

HuaiDJ Toolbox is a Windows application for preparing audio, organizing DJ library files and checking library health. This source preview uses the archived **0.1.7-curation.5** workspace. It contains the unified Toolbox entry point, companion frontends, Rust workflow crates and authored test fixtures.

The checked source tree completed an offline Windows x64 Cargo check of `huaidj-dj-tools` with the pinned Rust 1.98.1 toolchain and externally supplied dependencies. That check covers compilation and build resources. Installation and real-library operation were outside this run.

- Entry point: `apps/dj-tools/src/toolbox.rs`
- Build: [Windows instructions](BUILDING.md)
- Fixtures: [public fixture scope](PUBLIC_FIXTURES.md)
- Code: [GPL-3.0-or-later](LICENSE) and [copyright notices](NOTICE)
- Assets and dependencies: [asset scope](ASSET-NOTICE.md), [third-party notices](THIRD_PARTY_NOTICES.md)

This preview is separate from the locally delivered 0.2.0 desktop candidate. For the newer standalone MP3 frame scanner, see the [Toolbox components repository](https://github.com/huaidj/huaidj-toolbox-components).
