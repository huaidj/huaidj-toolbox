# Importer contract: style decisions and write targets (2026-10-14)

For the rekordbox importer/writer component. The style classifier never opens
the database; it produces **decisions** and, after explicit user acceptance,
**write plans**. The importer executes plans inside its own safety gates
(D1–D3) and owns the transaction, backups and display-layer acceptance.

## 1. Pipeline

```
real audio ──decode──> CLAP embedding ──cosine──> model candidates (A)
                                                     │
 online collector ──> evidence.json ──'mixtape.style-evidence.v1'──┐
 existing library ──> (same file, `library` field, source C)───────┤
                                                     ▼
                                  decision (pure, per track)
                                                     ▼
                       user review UI ──accepts specific fields──> write plan
                                                     ▼
                                        importer (rekordbox writer)
```

Entry points (Rust, `huaidj-style-classifier`):

- `analyze_with_evidence(&Request, Option<&Evidence>, &AtomicBool, &dyn Fn(Value)) -> Result<Value>`
  — full run; every `items[i]` carries a `decision` object
  (`mixtape.style-decision.v1`). `analyze(...)` is the offline form (no
  evidence → source B skipped, verdict still produced).
- `load_evidence(path) -> Result<(ReadOnlyFile, Evidence)>` — binds
  `mixtape.style-evidence.v1` with hash + byte facts, refuses links and
  out-of-scope identities.
- `decision::decide(&Taxonomy, &[Candidate], Option<&TrackEvidence>) -> Result<Decision>`
  — the pure arbitration core (unit-tested; test cases in `src/decision.rs`).
- `decision::resolve_conflict(&Taxonomy, &Decision, "model"|"online") -> Result<Decision>`
  — after the human picks a side in a conflict card.
- `decision::comment_block(&class_name, &basis) / apply_comment_block(existing, block) / parse_comment_style(comment)`
  — the `[MIXTAPE]` bracket block for `djmdContent.Commnt`.
- `decision::style_write_plan(&Taxonomy, &Decision, id, &ExistingFields, &WriteAcceptance, stamp) -> Result<StyleWritePlan, PlanRefusal>`
  — the plan builder; `Err` when the user may not write yet.

CLI: `HuaiDJStyle <request.json> <new-report.json> [evidence.json]`.

## 2. Verdicts (never auto-write; `auto_write` is always `false`)

| verdict | meaning | apply gate |
|---|---|---|
| `confirmed` | model and online map to the same official class | `suggest_apply` |
| `limited` | exactly one source produced a class | `user_confirm_only` |
| `conflict` | model vs online disagree | `user_choice_required` (stop; conflict card) |
| `unknown` | not enough evidence | `none` |

`conflict` never carries `class_name`; the card lists the two choices and their
basis. `online_state` is `consulted`, `skipped_offline` or `no_usable_tags`; the
existing library value is reported as `库里现有：X，本次检测：Y` and never
decides or gets overwritten by itself.

The model side of the conflict card carries the cosine similarity; it is a
similarity, not a probability, and the run keeps
`scores_are_calibrated_probabilities=false`, `source_confidence="unknown"`.

## 3. Write targets

Field mapping (style, star and notes stay separate fields; human values win):

| target | table.column | value |
|---|---|---|
| style/genre | `djmdContent.Genre` | official Discogs-400 class name (`family---style`), e.g. `Electronic---Techno` |
| comment | `djmdContent.Commnt` | user text preserved + one machine block `[MIXTAPE]style=<class>; source=<basis>[/MIXTAPE]` |
| tag | `djmdMyTag` (definition) + `djmdSongMyTag` (association) | tag name = official class name |

Comment-block semantics (`apply_comment_block`): anything outside the
`[MIXTAPE]…[/MIXTAPE]` markers is preserved byte for byte; an existing machine
block is replaced in place (idempotent, no duplicates); if absent, the block is
appended with one space. `parse_comment_style` reads the last block back.

`style_write_plan` rules:

- `conflict` without `resolve_conflict` → `Err("conflict_requires_user_choice")`.
- `unknown`/held → `Err("no_style_decision")`.
- no accepted field → `Err("no_accepted_field")`.
- only accepted fields appear in `changes`; a non-empty existing genre that the
  user chose to replace is marked
  `note="existing_value_replaced_by_user_choice"` (the plan still shows the old
  value in `before`).
- `mytag.definition_required=false` means the `djmdMyTag` definition already
  exists and only the association is added.

Example plan for `Electronic---Techno` (accepted genre+comment+tag), generated
by the unit test `write_plan_example_for_the_importer_contract`:

```json
{"schema":"mixtape.style-write-plan.v1","id":"1","verdict":"confirmed",
 "class_name":"Electronic---Techno","family":"Electronic",
 "basis":["model","online"],"basis_text":"模型+在线一致",
 "auto_write":false,"human_accepted":true,"resolved_by_human":false,
 "source_confidence":"unknown","release_verified":false,
 "stamp":"<caller-stamp>",
 "changes":[
   {"target":"djmdContent.Genre","before":"Techno","after":"Electronic---Techno",
    "note":"existing_value_replaced_by_user_choice"},
   {"target":"djmdContent.Commnt","before":"用户原文",
    "after":"用户原文 [MIXTAPE]style=Electronic---Techno; source=model+online[/MIXTAPE]",
    "note":"bracket_block_appended_user_text_preserved"}],
 "mytag":{"name":"Electronic---Techno","before":[],"after":["Electronic---Techno"],
          "tables":["djmdMyTag","djmdSongMyTag"],"definition_required":true},
 "note":"只包含用户已接受的字段；未接受或人工保护的字段不产生变更。"}
```

## 4. Evidence file (`mixtape.style-evidence.v1`)

```json
{"schema":"mixtape.style-evidence.v1","note":"<optional provenance>",
 "tracks":[{"id":"<request input id>","online_available":true,
            "online":[{"tag":"techno","source":"bandcamp","score":0.62}],
            "library":{"genre":"Techno","mytags":["收藏"],"comment":"…"},
            "note":"<optional per-track provenance>"}]}
```

- `source` ∈ `bandcamp` (priority 1), `discogs`, `beatport`. Bandcamp is
  preferred; the legacy `GENERIC_BANDCAMP_TAGS` filter is applied to every
  source and a bare family name (`electronic`) never becomes a class.
- Unknown/out-of-scope `id`s are refused (`evidence_out_of_scope`); ids must be
  unique. `online_available=false` with non-empty `online` is refused.
- The collector (online part) is a separate component: it must fetch Bandcamp
  first, then Discogs release styles / Beatport genre, and record the raw tags;
  this crate only maps tags to official classes (alias table in
  `src/taxonomy.rs`) and never fabricates evidence.

## 5. What the importer must not do

- Do not write on `conflict` or `unknown`; do not write any field without the
  user's per-field acceptance.
- Do not touch `Rating`, cue data, playlists, paths or any non-target column.
- Do not treat `confirmed` as a release/genre verification: the run keeps
  `release_verified=false` and `source_confidence="unknown"`.
