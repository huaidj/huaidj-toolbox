## Offline style classifier integration (2026-10-13)

坏DJ工具箱's B1 style review now uses the `huaidj-style-classifier` GPL-3.0-or-later
crate and reproducible exporter. The existing Curator star/comment workflow is
retained, with its own original notices and guarded writer. MAEST weights and
labels are not used or bundled. LAION `larger_clap_music` revision
`a0b4534a14f58e20944452dff00a22a06ce629d1` declares Apache-2.0 in its model card.
坏DJ工具箱 exports a normalized audio encoder to ONNX opset 17 and normalized
512-dimensional text vectors from its own DJ prompts. Original model card,
full Apache text and modification notice accompany the separately packaged
resources. Microsoft ONNX Runtime 1.22.1 retains its MIT license and complete
ThirdPartyNotices; ort 2.0.0-rc.10 retains its own original notices.
The current full Cargo graph has 19 workspace packages, 316 registry packages
and 571 notice texts. Historical counts below belong to their exact stages.
Cosine similarity is not a calibrated probability, verified release genre or
classification accuracy test. Saved human choices do not certify a source.
This integration does not clear historical privacy, exact media-tool source
or complete binary publication gates. Third-party licenses are not replaced.

## Discogs-400 official style taxonomy (2026-10-14)

The classifier vocabulary is the official **Discogs-400** taxonomy: 400
`family---style` class names (Electronic 106, Rock 91, Latin 35, Folk/World/
Country 27, Hip Hop 26, Jazz 25, Pop 16, Funk/Soul 15, Classical 13, Non-Music
13, Blues 12, Reggae 11, Stage & Screen 4, Brass & Military 3, Children's 3).

- Source of the strings: `genre_discogs400-discogs-effnet-1.json` from the MTG
  (Music Technology Group, Universitat Pompeu Fabra) Discogs-400 EffNet release,
  https://essentia.upf.edu/models/classification-heads/genre_discogs400/genre_discogs400-discogs-effnet-1.pb
  (release date 2023-05-04). The underlying names come from the Discogs style
  taxonomy.
- License position: Discogs taxonomy data is published under CC0; the MTG
  metadata/weights are linked to Essentia (AGPL-3.0) and non-commercial (NC)
  terms. Per the project policy of 2026-10-14, 坏DJ工具箱 is open source
  (GPL-3.0-or-later) and non-commercial: NC assets are permitted, are registered
  here, and the release notes must state that this distribution contains
  non-commercial-licensed resources and is for non-commercial use only (the
  restriction applies to those resources, not to the GPL code).
- What is used and what is modified: only the 400 plain class-name strings were
  extracted into `crates/style-classifier/classes.json`
  (`mixtape.style-prompts.v1`). No Essentia code, binaries, weights or resource
  files are copied into the repository or the product. The prompt vectors for
  the classifier are exported by the project's own `export_model.py` from the
  unchanged LAION CLAP checkpoint; they contain no MTG content.
- Runtime use: class names are matched, displayed and written as the official
  taxonomy; model scores remain cosine similarities, never probabilities.

# Third-party notices

## Separately packaged 坏DJ工具箱 Curator 0.3.4 (2026-10-13)

The optional `tools/curator` component reuses the existing Rust Curator at
source revision `47dc898774d97889a4bdba262557479e1455c608`, licensed under
GPL-3.0-or-later. The main frontend communicates with its exact pinned CLI to
measure relative energy/volume and adopt explicitly selected fields. Its source
is not merged into the main Cargo dependency graph; counts in the main dependency
inventory cover that graph only. Curator's own NOTICE, THIRD_PARTY.md, SPDX SBOM,
exact dependency notices, native build receipt and license texts are retained
under `tools/curator`. Corresponding application and dependency/native sources
are included as the two versioned ZIP archives in `tools/curator/source`.

MAEST weights, label assets and ONNX Runtime are not bundled or loaded by this
bridge. Curator's external-model terms remain a separate unresolved distribution
gate; the project's GPL does not grant rights to weights, music, artwork or
private database contents. No model-terms acceptance is inferred by packaging.

## Encrypted decoder reuse (2026-10-13)

`third_party/dj-audio-bridge` is the existing 坏DJ工具箱 Rust decoder, retained as a
library with its original algorithm modules and tests. The combination remains
GPL-3.0-or-later. QMC code comes from ownlight6/qmc-decoder at
293bdc262a2f59ab6d45fa7149ce6c3f4ebfba54 (GPL-3.0-or-later); legacy KGM/VPR code
derives from Lin-M11/MusicUnlock (MIT); KGM v3/v5, KWM and explicit key-database
handling derive from Aaron-gx/KGG-Decryptor at
051fe45f072f178a2c6355f32ae971219b93d1cd (MIT).

Original full notices are in `third_party/dj-audio-bridge/licenses/`, original
references and provenance in its `vendor/` and `docs/UPSTREAM_MANIFEST.json`.
This integration pins dependencies, uses the existing shared SQLCipher/OpenSSL,
links its required Windows system library, and lets product callers choose an
owned temporary directory. The streaming cipher modules are not rewritten.
The protected adapter in `crates/conversion-core/src/dj_unpack.rs` is adapted
from the historical rekord-ripper-mixtape adapter and retains the existing
upstream notices recorded below.

Synthetic integration samples use self-generated audio/images. Historical
public golden vectors remain test evidence; publication rights for their music
content need review. No client credentials or real songs are published by this
intake. Key-required containers are not a promise of automatic key acquisition.

坏DJ工具箱-owned contributions are GPL-3.0-or-later. Third-party files and components retain their own licenses and authorship; the root license does not relicense them or online music/artwork data.

## Adapted code and format knowledge

| Component | Exact local scope / origin | Notice and status |
| --- | --- | --- |
| ncmdump-go v1.7.5 | `crates/conversion-core/src/ncm.rs`, bounded streaming Rust adaptation | MIT; Copyright (c) 2018-present TaurusXin and contributors. Exact tagged notice: `LICENSES/ncmdump-go-MIT.txt`; https://git.taurusxin.com/taurusxin/ncmdump-go/src/tag/v1.7.5/LICENSE . 坏DJ工具箱 adaptations are GPL-3.0-or-later. No Go binary is declared in the current DJ candidate. |
| pyrekordbox | Public format algorithm acknowledged in `crates/rekordbox-scope/src/lib.rs`, inherited through the earlier owned fork | MIT; Copyright (c) 2022-2025 Dylan Jones. `LICENSES/pyrekordbox-MIT.txt`; https://github.com/dylanljones/pyrekordbox . The exact earlier upstream commit is not established by this turn; no attribution is removed. Fixed RFC 1924 decoding is precomputed with Python's standard library, not copied from the removed base85 library. |
| rekord-ripper / sealed v42 adaptation | `crates/audio-check-native/src/pcm.rs`; original files preserved under `crates/audio-check-native/reference/` | Original `v42-Cargo.toml.orig` and current upstream declare MIT OR Apache-2.0; the inherited generated/forked `v42-Cargo.toml` declares GPL-3.0-or-later. Preserve both declarations, original source and Copyright (c) 2026 Jack Hogan notices. Full texts: `LICENSES/rekord-ripper-MIT.txt`, `LICENSES/rekord-ripper-APACHE.txt`. https://github.com/ImTheSquid/rekord-ripper . This is a recorded historical difference, not an assertion that 坏DJ工具箱 owns the upstream work. |

`base85` 2.0.0 was removed from the current dependency graph due to its `MPL-2.0-no-copyleft-exception` declaration. Older local candidate binaries and reference manifests remain historical evidence and are not cleared for public release by this removal.

## Rust dependencies

`THIRD_PARTY_DEPENDENCIES.json` is generated from the exact Cargo.lock, each matching vendored package manifest and package checksum. It records original license expressions, including legacy slash expressions without silently treating `AND` as `OR`. `THIRD_PARTY_LICENSES.txt` reproduces available license/copyright/NOTICE files, with package/path boundaries and hashes in the inventory. Preserve the selected licenses and required attribution when redistributing. Platform-specific lock entries are included; this inventory is not a claim that all entries are linked into a particular EXE.

Fifty-three registry packages contain no standalone notice file. Fifty are supplemented from their declared repositories at the exact commits recorded in their `.cargo_vcs_info.json` — twenty-two from the original intake, plus twenty-eight added on 2026-10-14 for the loudness/analysis/tagging intake (`binrw`, `binrw_derive`, `dasp_frame`, `dasp_sample`, `lofty` 0.25.3, `lofty_attr`, `modular-bitfield-impl`, `ogg_pager`, `parse-display`, `parse-display-derive`, `structmeta`, `structmeta-derive` and the sixteen `symphonia` 0.5.5 crates); `LICENSES/DEPENDENCY_NOTICE_SOURCES.json` records those URLs and hashes. `modular-bitfield-impl` 0.11.2 publishes no `.cargo_vcs_info.json`, so its MIT/Apache notices were taken from the repository's `master` branch at commit `3eb7cfce96ab` and the exact release commit remains unverified. `selectors` is supplemented with the unmodified standard MPL-2.0 text from the checksum-verified `cssparser` package, explicitly identified as a standard-text supplement. The two winapi GNU target crates are supplemented with the winapi-rs project MIT/Apache notices from checksum-verified sibling `winapi` 0.3.9; the exact GNU target-crate VCS correspondence remains unverified. These limits are retained in the index, not presented as exact-source clearance.

WRY and the Rust Windows bindings retain their Apache/MIT terms. MPL, Unicode, Zlib and other notices are retained separately. This mechanical inventory does not by itself decide every license compatibility, asset right or binary corresponding-source obligation; missing text or mismatched checksums are errors to resolve before release.

## New dependency intake: loudness / analysis / tag integrity (2026-10-14)

The D9 intake (report: `findings/D9-vendor-new-deps.md`) vendored six new direct dependencies for the offline build and staged them in `crates/loudness` (package `huaidj-loudness`, GPL-3.0-or-later, smoke test only until the P5/P6/B4-03 wiring lands):

| Direct dependency | Pin | License (verified against the vendored crate) | Notes |
| --- | --- | --- | --- |
| `ebur128` | 0.1.10 | MIT (`LICENSE` in the crate) | P5 EBU R128 loudness and true-peak metering. |
| `stratum-dsp` | 1.0.0 | MIT OR Apache-2.0 (`LICENSE-MIT` + `LICENSE-APACHE` in the crate) | P6 BPM/key/beat grid. The optional `ml` feature is deliberately NOT enabled: its upstream ONNX path is a placeholder. |
| `rekordcrate` | 0.3.0 | MPL-2.0 (`COPYING` in the crate) | P6 ANLZ / `export.pdb` structures. MPL-2.0 is file-level copyleft and, absent the "Incompatible With Secondary Licenses" notice, §3.3 leaves GPL-3.0-or-later distribution lawful. |
| `lofty` | 0.25.3 | MIT OR Apache-2.0 (no license file in the crate; supplemented from `Serial-ATA/lofty-rs` commit `423ff7141487`) | Tag read cross-validation for B4-03. 0.25.4 is not used: it requires `flate2 ^1.1.10` while `crates/rekordbox-scope` pins `flate2 = "=1.1.9"`, and 0.25.4 with `default-features = false` does not compile (upstream missing imports in the cfg'd-out compression branch). 0.25.3 keeps flate2 at the pinned 1.1.9 and keeps the default ID3v2 compression support. |
| `encoding_rs` | 0.8.42 | (Apache-2.0 OR MIT) AND BSD-3-Clause (`LICENSE-APACHE`, `LICENSE-MIT`, `LICENSE-WHATWG` in the crate) | Explicit non-UTF-8 tag decoding without lossy replacement. |
| `chardetng` | 1.0.0 | Apache-2.0 OR MIT (`LICENSE-APACHE` + `LICENSE-MIT` in the crate) | Charset detection feeding that decoding. |

The intake adds 77 vendored registry packages (the six direct dependencies plus their dependency trees). `stratum-dsp` pulls `symphonia` 0.5.5 as a hard dependency, so the MPL-2.0 `symphonia-*` decoder crates enter the lock even though the product pipeline does not use them for decoding; `binrw` is also a direct dependency of `crates/loudness` because the ANLZ parse/serialize traits must be in scope for that crate's smoke test. The vendor directory is kept exactly equal to the lock's package set; the interim `lofty` 0.25.4 copy from the first vendoring attempt was removed again when the pin moved to 0.25.3.

## Native libraries and external tools

| Component | Current evidence | Release obligation |
| --- | --- | --- |
| SQLCipher, vendored through `libsqlite3-sys` 0.38.0 | Preserve exact vendored `sqlcipher/LICENSE` as `LICENSES/SQLCipher.txt`, BSD-style terms. `libsqlite3-sys` wrapper's MIT declaration does not replace the embedded C library notice. SQLite upstream is separately public domain. | Preserve applicable copyright/conditions in source and binary documentation; record exact amalgamation source and build. |
| OpenSSL 3.5.4 local static library | Version confirmed from the build's `opensslv.h`. Apache-2.0 text retained at `LICENSES/OpenSSL.txt`; no extra OpenSSL exception is added for this observed 3.x build. | Identify exact source, patches and build; retain applicable upstream notices. Changing to a different OpenSSL version requires fresh license review. |
| Conversion FFmpeg 9.0.2 | Current exact EXE SHA `560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3`; `-L` reports LGPL 2.1-or-later. Separate child process; custom audio build includes libmp3lame/libopus/libvorbis/zlib. | Supply applicable texts, exact FFmpeg and enabled-library sources/notices and build scripts with the binary release. Complete corresponding-source intake is pending. |
| Scan FFmpeg / ffprobe 9.0 Gyan | Exact SHAs: `05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740` / `51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b`; build uses `--enable-gpl --enable-version3`, `-L` reports GPL v3. | Exact sources/configuration/patches and enabled-library notices remain pending; a link to a newer build is not the corresponding source. https://ffmpeg.org/legal.html and https://www.gyan.dev/ffmpeg/builds/ . |
| Microsoft WebView2 / Windows runtime components | Needed by the native UI; not declared as GPL-owned code. | Acquire/distribute under applicable Microsoft terms; the Rust wrapper license does not grant runtime redistribution rights. |

## Services, artwork and design inputs

TheAudioDB, MusicBrainz/CAA, NetEase and QQ are independent services with their own data/content rights and usage rules. Provider identifiers, attribution and match evidence should accompany downloaded artwork; downloading does not make it GPL. TheAudioDB free-development/appstore restriction is recorded in OPEN_SOURCE.zh.md. Do not publish a developer's cache or private music library as a project fixture.

The current B1 interface retains supplied design provenance in `apps/dj-tools/DESIGN_SOURCE.json` and does not include prototype music or image data. Redistribution of original design ZIPs/PNGs/SVGs and third-party fonts/artwork needs a separate rights check. No affiliation or endorsement by rekordbox/Pioneer/AlphaTheta or other referenced brands is claimed.
