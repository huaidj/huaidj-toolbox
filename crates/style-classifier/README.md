# Offline style suggestions (official Discogs-400 vocabulary)

坏DJ工具箱's existing B1 library tool reads rekordbox and playlists automatically,
then analyzes the selected scope with the bundled CPU model. No audio is uploaded.
The immutable per-audio cache binds the audio hash, model, prompt vectors,
runtime, decoder and preprocessing version. An interrupted batch retains fully
completed tracks; retrying the same playlist reuses them. Missing or undecodable
files are held individually. Cache hits do not create a model session.

The vocabulary is the official Discogs-400 taxonomy (400 `family---style` class
names, `classes.json`, schema `mixtape.style-prompts.v1`). Family merge,
normalized matching, the online-tag alias table and the coarse display buckets
live in `src/taxonomy.rs`; the historical authored vocabulary no longer exists.

Candidates are cosine prompt similarities, not calibrated probabilities or
verified release genres. Every item additionally carries a three-source
`decision` (`mixtape.style-decision.v1`): model + online evidence + the existing
rekordbox value, arbitrated by `src/decision.rs` — same official class on both
sides → `confirmed`; disagreement → `conflict` (stop, conflict card, never
auto-write); one source → `limited`; nothing usable → `unknown`. The existing
library value is shown as `库里现有：X，本次检测：Y` and never overwrites
anything by itself. Without an evidence file the run degrades offline: the
online source is skipped but every track still gets a verdict. Human choices are
saved as review records; this stage does not apply style metadata itself.

Write targets for the importer are pure functions plus a contract document
(`IMPORTER_CONTRACT.md`): `style_write_plan` maps the accepted fields to
`djmdContent.Genre` (official class name), `djmdContent.Commnt` (user text
preserved + one `[MIXTAPE]…[/MIXTAPE]` bracket block) and `djmdMyTag` /
`djmdSongMyTag` (tag name = official class name). Plans are only produced after
the user accepts specific fields and always carry `auto_write=false`.

The crate also builds the independent `HuaiDJStyle` CLI. Run
`HuaiDJStyle request.json new-report.json [evidence.json]`. Output paths must be
new, local, and have existing ordinary parent directories. Exit 0 means a
completed, partial or cancelled report was saved; inspect its status, counts and
`decision_counts`. Exit 2 means the request/resources failed. Stdout provides
JSON progress lines and a final JSON summary; stderr holds a JSON error. The
core accepts up to 100000 explicitly identified tracks, not an implicit
directory or full library write.

Request schema: `mixtape.style-request.v1`. `assets` includes `model`, `vectors`,
`runtime`, `ffmpeg`, each `{path, sha256, bytes}`. `inputs` is an explicit array
of `{id, uuid, path}`. `cache` is an existing ordinary local directory. Unknown
fields and duplicate/missing identities fail. The approved resource hashes are
in `src/lib.rs`. CPU inference is ONNX Runtime 1.22.1 / ort 2.0.0-rc.10.

Evidence join (Q24/M9): the optional 4th argument is `mixtape.style-evidence.v1`
produced by `HuaiDJEvidence`, and tracks are joined to `inputs` **by `id` string
equality** — an evidence id outside the input scope is refused
(`evidence_out_of_scope`), and a missing id simply means that track runs without
the online source. The evidence request and the style request only share that one
id space (`evidence-request.tracks[].id == style-request.inputs[].id`); the two
documents are schema-incompatible otherwise. Check alignment before a run with
`HuaiDJEvidence check-ids <evidence-request.json> <style-request.json>`
(read-only; see `crates/online-evidence/README.md` §id 空间).

The model derives from `laion/larger_clap_music` at revision
`a0b4534a14f58e20944452dff00a22a06ce629d1`, declared Apache-2.0 by its model card.
`export_model.py` and `classes.json` reproduce the exact approved ONNX encoder
and the 400-class text vectors over the official class names, without user audio.
The original local checkpoint hash is
`5c289311f4a030d768af7ffbfdecd01b008aa64824211899a4e59f4f9d154fd1`.
Approved assets (2026-10-14): `audio-model.onnx`
`db3d1336ad0173765fd8efbe281511c3f004f5f39d3427a71491a944f9389b0e` (277177900
bytes, unchanged) and `text-vectors.json`
`833e416e25e1af339d8bfc85797496547036fe8adb40055c0c24fe4b53b87a4d` (5981247
bytes). That vectors hash supersedes the 71-class authored vocabulary
`a5a8839b4781d8607641b1329c13f32493ce818db30f60a5adee3485a30c862e`
(1061884 bytes); the runtime refuses any other prompt-vector file
(`unapproved_asset`), any vocabulary that is not exactly the embedded
Discogs-400 list (`vectors_vocabulary_not_official`), and any byte/hash
mismatch (`asset_changed`).

Use torch 2.6.0+cpu, Transformers 4.48.3, ONNX 1.17.0 and NumPy 2.2.6 in an
isolated environment, then run `python export_model.py --checkpoint-dir LOCAL
--out NEW`. Preserve the original model card, Apache full text, modification
notice, runtime MIT license and ThirdPartyNotices when distributing resources.
The project GPL does not relicense them or the music. Discogs-400 class-name
provenance and the non-commercial registration are in `THIRD_PARTY_NOTICES.md`.
