use crate::desktop::VERSION as BUILD_REVISION;
use crate::user_audio;
use serde_json::json;
fn package_identity() -> serde_json::Value {
    json!({"binary":"HuaiDJPrepare","build_revision":BUILD_REVISION,"inventory_adapter_version":huaidj_library_inventory::cli::ADAPTER_VERSION})
}
pub fn run(args: Vec<String>) -> i32 {
    if args == ["--help"] || args == ["-h"] {
        println!("Encrypted quality: health scan --request JSON --request-sha256 SHA --tools JSON --tools-sha256 SHA --out NEW_OWNED_DIR --json; health verify --result JSON --result-sha256 SHA --tools JSON --tools-sha256 SHA --json. Requests may explicitly supply key_file/key_database; no client discovery. Measurements retain the encrypted source fact and verified decoded-original receipt; missing keys remain unmeasured. guided prepare/scan/quality-scan/file-covers accept --key-file/--key-database. guided file-covers --workdir OWNED_ROOT --source ABS_AUDIO [--source ABS_AUDIO ...] --json only recovers local pictures; NCM header preferred; decoded original payload otherwise; no transcode or source write; inspect partial/cancelled and per-item unavailable states.");
        println!("Automatic Rekordbox: guided rekordbox --workdir OWNED_JOB --state-root APP_WORK_ROOT --json; guided quality-auto|history-auto --workdir OWNED_JOB --run REKORDBOX_SESSION --session-sha SHA [--playlist-id ID | --scope all] --json. First use creates unmeasured quality and local-source-pending cover worklists without opening media. Older saved snapshots: guided rekordbox-initialize with the same owned state root. Existing exclusions survive database revisions; modified inputs are rejected. HuaiDJWorkbench --cli uses this dispatch without opening a window.");
        println!("Configured original-library preparation (formal writes default disabled):\nguided configured-cover-preview --workdir ROOT --preview SIGNED_HISTORY_PREVIEW --preview-sha SHA --track-id ID [--track-id ID] --json\nguided configured-cover-dry-run --workdir ROOT --run CONFIGURED_PREVIEW --session-sha SHA --json\nguided configured-cover-restore --workdir ROOT --run RETURNED_OWNED_OPERATION --json\nReads actual masterDbDirectory, preserves original layout, includes complete assets/auxiliary/empty directories; reports existing writer locks and original authority/lifecycle holds. Explicit saved correct 1-3 only; dry-run and restore modify owned copies only. No desktop interaction.");
        println!("Saved per-track tags: guided tag-audit --workdir ROOT --source FILE [--source FILE] [--inventory INVENTORY --track-id ID] --json; guided tag-review --workdir ROOT --run SESSION --session-sha SHA --track-id KEY --decision repair|keep|hold --review TEXT [--title TEXT --artist TEXT --album TEXT --version TEXT --genre TEXT --comment TEXT] or --input DECISION_JSON; guided tag-preview --workdir ROOT --run SESSION --session-sha SHA --track-id KEY [--track-id KEY] --json. Existing guided apply/status/cancel/resume use saved tag tasks. Original new copies only; no library/manual overwrite.");
        println!("Historical cover worklist (metadata only; preserves original protected fields):\nguided history --workdir ABS --inventory ABS --coverage-audit ABS --artwork-root ABS --json\nguided history-source --workdir ABS --run ABS_HISTORY --track-id ID --route direct|offline --json\nguided history-candidate --workdir ABS --run ABS_HISTORY --track-id ID --candidate SOURCE_RECORD_ID --json\nguided history-local-index --workdir ABS --run ABS_HISTORY [--track-id ID] --json (database images only; no audio/network or automatic approval)\nguided history-review --workdir ABS --run ABS_HISTORY --track-id ID [--candidate SOURCE_RECORD_ID_OR_IMAGE_ID] [--source-session ABS_PUBLIC_SOURCE] --decision correct|wrong|unknown|held --review TEXT --role source_image|front_reviewed --json\nguided history-preview --workdir ABS --run ABS_HISTORY [--track-id ID] --json\nOpen saved worklist with status. Correct requires an explicitly selected bound image; unknown/wrong/held remain unassociated. Apply uses the existing isolated batch writer, cancel/checkpoints/new-directory resume/restore. Index-uncovered and prior-probe-no-art remain separate; denied/unchecked rows are excluded.");
        println!("HuaiDJWorkbench native Windows GUI: file/folder/current readonly library -> preview -> execute -> status/cancel/resume; tools and hashes are automatic.\nShared Rust CLI; saved organization revisions use the SHA returned by status:\nguided prepare --workdir ABS_ROOT --source ABS_AUDIO_OR_NCM [--root ABS_FOLDER] [--preset Original|Wav16|Wav24|Flac] --json\nguided apply --workdir ABS_ROOT --preview ABS_PREVIEW_DIR --json\nguided library|health --workdir ABS_ROOT --input ABS_DB_OR_EXISTING_RESULT --json\nguided suggest|cover --workdir ABS_ROOT --inventory ABS_INVENTORY [--track-id ID] --json\nguided organization-review --workdir ABS_ROOT --run ABS_SAVED_SESSION --session-sha SHA --entry REVIEW_KEY --decision accept|reject|held|select|map|exclude --review REASON [--candidate OBJECT_REF] --json\nguided organization-export --workdir ABS_ROOT --run ABS_SAVED_SESSION --session-sha SHA --json\nguided organization-prepare --workdir ABS_ROOT --run ABS_SAVED_SESSION --session-sha SHA --track-id REVIEW_KEY [--track-id REVIEW_KEY] --json\nguided organization-import --workdir ABS_ROOT --input ABS_COPIED_SESSION --session-sha SHA --json\nguided set --workdir ABS_ROOT --run ABS_COMPLETED_PREPARE --json\nguided status|cancel|resume|restore --workdir ABS_ROOT --run ABS_PREVIEW_DIR --json\nCover execution requires explicit --review TEXT --role source_image|front_reviewed; only new isolated databases. Native GUI UAT and production acceptance remain separate.\n");
        println!("Quality coverage: guided quality --workdir ABS --inventory ABS --coverage-audit ABS --cache ABS_HEALTH --json\nScope preview: guided quality-scope --workdir ABS --run ABS_QUALITY_SESSION [--playlist-id ID | --scope all] --json\nSelected measurement: guided quality-scan --workdir ABS --run ABS_QUALITY_SESSION [--track-id ID | --playlist-id ID | --scope all] [--fresh yes] --json\nCheckpoint progress: guided quality-progress --workdir ABS --run ABS_SCAN_SESSION --json (metadata only; status verifies completed content)\nSaved quality/scan tasks: guided status|cancel|resume --workdir ABS --run ABS_SESSION [--fresh yes] --json. Quality resume can use a new workdir; encrypted format or mastering ancestry remains unknown without evidence.");
        println!("Rekordbox import set (one folder per playlist plus the manifest the importer reads):\nlibrary import-set plan REQUEST SHA NEW_PLAN_DIR --json (NEW_PLAN_DIR must be a new directory inside the request's manifest_root)\nlibrary import-set apply PLAN_DIR SHA --tools TOOLS --tools-sha256 SHA --json\nlibrary import-set status MANIFEST SHA --json\nEach playlist names a SHA-bound completed batch run; every recorded output and cover binding is re-verified before writing, cover embedding is MP3 ID3 APIC only and publishes only when the decoded audio is unchanged and the embedded picture hashes equal the retained cover, and rekordbox_import stays NOT_RUN. The plan also prints a read-only new/reuse precheck (basis=read_only_precheck, saved as reuse-precheck.json beside plan.json) that shares the apply publish predicate.");
        println!("Saved cover scope: guided history-scope --workdir ABS --run ABS_HISTORY [--playlist-id ID | --scope all] --json. Existing DB references and missing targets remain distinct. Review decisions survive scope changes; only scoped correct decisions can enter preview. Signed cover review recovery stays in the same workdir and creates a fresh task directory.");
        println!("Public cover sources (no NCM/local image required):\nguided source --workdir ABS --inventory ABS --track-id ID --route direct|proxy|offline --json\nguided source --workdir ABS --run ABS_SEARCH --recording MBID --release MBID --route offline --json\nguided source-review --workdir ABS --run ABS_FETCH --candidate IMAGE_ID --decision correct|wrong|unknown|held --review TEXT --role source_image|front_reviewed --json\nSearch/provider front never verifies local recording/release identifiers. Review correct is manual only; unknown/wrong/held never associates. Proxy is existing static configuration; no credentials, retries or route fallback.");
        println!("Current library workflows:\nlibrary database export REQUEST SHA --json (configured database path, closed snapshot, readonly media pins)\nlibrary database cover-pilot REQUEST SHA --json (1-3 exact identities, new isolated restore only)\nlibrary database cover-rehearsal-catalog REQUEST SHA --json (owned rehearsal-library only; original export closed gate preserved)\nlibrary database cover-rehearsal REQUEST SHA --json (owned rehearsal-library clone only; fresh backup, exact transaction, derived assets, PCM and readback)\nlibrary database cover-rehearsal-restore REQUEST SHA --json (authenticated owned operation; current DB/assets/aux CAS; whole restore)\nhealth declared INVENTORY SHA REQUEST SHA --json (all declared objects accounted; 1-4 owned workers, cache/resume)\nhealth merchant-review INVENTORY SHA REQUEST SHA --json (official page evidence; unknown recording/price/tax/FX stays unknown)\nManual-star learning is opt-in in library assistant requests; every suggestion preserves manual fields.");
        println!("Shared Rust batch workflows:\ntools init ABS_EXISTING_WORKDIR ABS_NEW_TOOLS_JSON --json\naudio batch plan ABS_REQUEST SHA ABS_NEW_PREVIEW --json\naudio batch apply ABS_PLAN SHA --json\naudio batch status ABS_RUN RESULT_SHA --json\naudio batch cancel ABS_PLAN SHA --json\naudio batch resume ABS_RUN RESULT_SHA ABS_NEW_RUN [ABS_NEW_MARKER] --json\nlibrary owned plan ABS_REQUEST SHA ABS_NEW_PREVIEW --json\nlibrary owned apply ABS_PLAN SHA --json\nlibrary owned status ABS_ORGANIZED_RUN MANIFEST_SHA --json\nlibrary owned resume ABS_CANCELLED_RUN MANIFEST_SHA ABS_NEW_RUN --json\nBatch preview probes metadata only. Only new derived outputs can be organized. Original library/RB/USB writes remain false.");
        println!("User file workflows are shared Rust modules; CMD/PowerShell only launch:\naudio file --source ABS_AUDIO_OR_NCM --workdir ABS_WORKDIR --tools ABS_TOOLS --preset Original --json [--apply]\naudio file --preview-dir ABS_PREVIEW_DIR --apply --json\naudio file-edit --source ABS_AUDIO --workdir ABS_WORKDIR --tools ABS_TOOLS --tags ABS_TAG_JSON --json [--apply]\naudio file-status --run ABS_PREPARED_RUN --json\ninventory local ABS_REQUEST SHA ABS_TOOLS SHA ABS_NEW_DIR --json\nlibrary xml|csv ABS_INVENTORY SHA ABS_EXPORT SHA --json\nNCM Original preserves decoded original FLAC/MP3 bytes; encrypted input remains read-only.");
        println!("Three workflows in one Rust binary:\n1. audio: plan/preview, apply-plan, prepare, edit-plan/edit, status, marker cancellation and cancelled-run recovery\n2. library: assistant, playlist JSON, local M3U/M3U8 migration and missing/ambiguous lists; existing organize/SET commands retained\n3. health: scan, content-bound cache/resume, spectrum clues, version-aware offers and budget\n\naudio edit-plan ABS_REQUEST SHA --json\naudio edit ABS_PLAN SHA ABS_TOOLS SHA --json\nlibrary assistant|playlist|m3u ABS_INVENTORY SHA ABS_REQUEST SHA --json\nhealth scan --request ABS_JSON --request-sha256 SHA --tools ABS_JSON --tools-sha256 SHA --out ABS_NEW_DIR --json\nhealth offers ABS_INVENTORY SHA ABS_REQUEST SHA --json\nhealth budget plan --request ABS_JSON --out ABS_NEW_DIR --json\n");
        println!("audio apply-plan --plan ABS_JSON --plan-sha256 SHA --request ABS_JSON --request-sha256 SHA --tools ABS_JSON --tools-sha256 SHA --out NEW_DIR --json\naudio status --run ABS_DIR --result-sha256 SHA --json\nExplicit owned single-source execution; candidate and RB/library permissions remain false.");
        println!("Post-detection metadata backfill (suggestions are read-only):\naudio backfill-suggest REQUEST SHA --json\naudio backfill-apply PLAN SHA --json\nDuration is reused from existing detection evidence and never re-decoded; non-UTF-8 tags are never silently replaced; apply writes a new owned copy only (source_write:false, rb_write:false).");
        println!("HuaiDJPrepare build {} (purchase core 0.5.2-purchase.2)\naudio plan|preview ABS_SEALED_INVENTORY SHA ABS_OPTIONS_JSON SHA\napply request optional cancel_marker: owned absolute path; recovery_of: {{run: ABS_CANCELLED_RUN, result_sha256: SHA}}; recovery preserves previous run and writes a new output\ninventory snapshot ABS_JSON SHA synthetic_snapshot|historical_export\ninventory m2 ABS_RECEIPT SHA ABS_SNAPSHOT SHA\ninventory capabilities --json\ninventory health-evidence ABS_SEALED_INVENTORY SHA ABS_STRICT_INDEX SHA\ninventory prepare-plan ABS_SEALED_INVENTORY SHA ABS_OPTIONS_JSON SHA\npurchase budget plan --request ABS_JSON --out ABS_NEW_DIR --json\npurchase capabilities --json\naudio prepare --request ABS_JSON --tools ABS_JSON --out NEW_DIR --json (request JSON, tools JSON and every source path must live under the process working directory = the owned workdir; --out must be a new child of it; guided prepare stages user files there automatically)\naudio capabilities --json\nlibrary organize plan|preview|copy|status --json\ncovers recover scan|plan|preview (JSON stdout; scan inputs are NCM only — ordinary wav/mp3/flac cover inventory runs through guided file-covers; a trailing --json is accepted and ignored)\ncovers recover apply: unsupported before input reads\ncapabilities --json\nPurchase: exit0 completed (including over budget); exit4 review; exit2 invalid; exit3 I/O.",BUILD_REVISION);
        println!("guided configured-cover-preview|configured-cover-dry-run|configured-cover-status|configured-cover-restore --workdir ROOT ... --json\nguided configured-publisher-status --workdir ROOT --json\nguided configured-cover-publish|configured-cover-publish-restore: implemented adapter, release policy off; input flags never grant original write authority");
        return 0;
    }
    let (code, value) = if args.first().map(String::as_str) == Some("guided") {
        crate::guided::cli(&args[1..])
    } else if args.starts_with(&["tools".into(), "init".into()])
        && args.len() == 5
        && args[4] == "--json"
    {
        match huaidj_batch_workflow::tools_init(
            std::path::Path::new(&args[2]),
            std::path::Path::new(&args[3]),
        ) {
            Ok(v) => (0, v),
            Err(e) => (
                2,
                json!({"status":"rejected","error":e,"source_write":false,"rb_write":false}),
            ),
        }
    } else if args.starts_with(&["audio".into(), "batch".into()]) {
        huaidj_batch_workflow::cli(&args)
    } else if args.first().map(String::as_str) == Some("audio")
        && matches!(
            args.get(1).map(String::as_str),
            Some("file" | "file-edit" | "file-status")
        )
    {
        user_audio::cli(&args)
    } else if args == ["--version", "--json"] {
        (
            0,
            json!({"schema":"mixtape.prepare-version.v1","version":BUILD_REVISION,"purchase_module_version":huaidj_purchase_budget::VERSION,"package_identity":package_identity()}),
        )
    } else if args == ["capabilities", "--json"] {
        let (code, mut cover) = huaidj_cover_workflow::cli(args.clone());
        cover["schema"] = json!("mixtape.prepare-capabilities.v2");
        cover["cover_adapter_version"] = cover["version"].clone();
        cover["version"] = json!(BUILD_REVISION);
        cover["purchase"] = huaidj_purchase_budget::capabilities();
        cover["inventory"] = huaidj_library_inventory::capabilities();
        cover["inventory"]["local_file_inventory"] = json!({"command":"inventory local REQUEST SHA TOOLS SHA NEW_DIR --json","media_read":true,"explicit_roots":true,"implicit_enumeration":false,"actual_tags":true,"hash_size_mtime_file_id":true,"NCM":"bounded header metadata; audio decode not run for inventory","RB_identity":"unknown","source_write":false,"rb_write":false});
        cover["package_identity"] = package_identity();
        cover["automatic_rekordbox"]=crate::desktop::contract()["automatic_rekordbox"].clone();
        cover["automatic_rekordbox"]["commands"]=json!(["rekordbox","rekordbox-scope","rekordbox-context","rekordbox-initialize","quality-auto","history-auto"]);
        cover["configured_cover_preparation"] = crate::desktop::contract()["configured_cover_preparation"].clone();
        cover["guided"] = json!({"version":BUILD_REVISION,"native_frontend":"HuaiDJWorkbench.exe","shared_rust_service":true,"commands":["library","prepare","apply","suggest","purchase","set","health","quality","quality-scope","quality-scan","quality-progress","scan","cover","coverage","history","history-scope","history-source","history-candidate","history-local-index","history-review","history-preview","status","cancel","resume","restore"],"manual_JSON_or_SHA_required":false,"optional_receipt_SHA_pins_previously_viewed_preview":true,"configured_library_key":"masterDbDirectory only","automatic_tool_provenance_and_SHA":true,"historical_health_review_no_rescan":true,"cover_queue_max_objects":10000,"internal_cover_pilot_max_objects":3,"history_worklist_audio_or_network_reads":0,"history_review_default":"unknown; explicit candidate and typed decision required","history_excluded":"permission denied and unchecked; no media/source opens","ordinary_duplicate_identity_rejected":true,"source_record_artwork_exception":"only missing target, exact current source ID/UUID/same audio bytes/current image SHA; protected fields unchanged","formal_database_write":false,"native_GUI_UAT":"NOT_RUN","production_accepted":false});
        cover["owned_cover_rehearsal"] = json!({"commands":["library database cover-rehearsal-catalog REQUEST SHA --json","library database cover-rehearsal REQUEST SHA --json","library database cover-rehearsal-restore REQUEST SHA --json"],"targets_max":3,"library_directory":"rehearsal-library under declared owned work root only","source":"same-audio database record, local images; no NCM or network","fresh_backup":"all owned library files including existing images and auxiliary files; verified reconstruction before mutation","transaction":"full snapshot SHA, logical fingerprint, exact ID/UUID/old ImagePath and protected fields","failure":"rollback database and added assets; preserve changed user data and report rollback failure","restore":"signed operation and current database/assets/auxiliary CAS","native_GUI_entry":"NOT_ADDED; advanced background CLI rehearsal","formal_database_write":false});
        cover["public_cover_source"] = json!({"version":BUILD_REVISION,"commands":["guided source","guided source-review"],"providers":["MusicBrainz recording/release","Cover Art Archive exact-release imagery"],"routes":["direct","proxy","offline"],"proxy":"current static user proxy only; no fallback","shared_rust":true,"NCM_or_local_image_required":false,"search_match_is_verified_identifier":false,"provider_front_is_independent_verification":false,"review_decisions":["correct","wrong","unknown","held"],"cache":"WinHTTP capability plus workspace-bound authenticated receipts; whole redirect chain exact-release validated; unsigned origin held","private_audio_network":false,"manual_notes_network":false,"saved_source_resume":"same authenticated request and cache, original selection, fresh directory, offline default","local_integrity":"Windows current-user DPAPI workspace anchor; no same-user native-code isolation","formal_database_write":false,"real_cover_correctness_acceptance":"PENDING_PUBLIC_PROVIDER_AVAILABILITY"});
        cover["database"] = json!({"commands":["library database export","library database cover-pilot"],"configured_path":"explicit_request_and_SHA","source_read_only":true,"public_database_format_algorithm":true,"credential_store_read":false,"whole_database_protection":true,"isolated_pilot_max_objects":3,"allowed_field":"ImagePath only on exact ID/UUID","fresh_restore_before_pilot":true,"production_database_write":false});
        cover["batch"] = json!({"version":huaidj_batch_workflow::VERSION,"commands":["audio batch plan","audio batch apply","audio batch status","audio batch cancel","audio batch resume"],"explicit_sources_roots":true,"preview_conversion":false,"NCM_health":"decode_and_prepare_then_scan_ordinary_outputs","mixed_failure":"partial","cancel":"marker_and_terminal_exit5","resume":"fresh_directory_reuses_status_verified_successful_outputs","edits":"exact_source_path_SHA_and_reviewed_local_artwork","tools_init":"tools init WORKDIR NEW_JSON --json","owned_output_organize":"library owned plan/apply/status/resume","legacy_synthetic_scope":"unchanged","original_library_write":false,"rb_write":false,"usb_write":false});
        cover["workflows"] = json!({
            "audio":{"plan_preview":"audio plan|preview INVENTORY SHA OPTIONS SHA","execute":"audio apply-plan","input_paths":"ordinary local drive paths; pinned readonly sources; full SHA and size CAS; new owned outputs","presets":["Original","Wav16","Wav24","Flac","Mp3","M4a","Aac"],"edit":"audio edit-plan/edit; local tags or reviewed artwork; decoded PCM equality and native post-scan","status":"audio status --run RUN --result-sha256 SHA --json","cancel":"owned marker file","recovery":"new output from SHA-bound cancelled run; preserve prior run"},
            "library":{"commands":["library assistant","library playlist","library m3u"],"input_formats":["sealed inventory JSON","migration JSON","UTF8 local M3U/M3U8"],"max_objects":10000,"max_playlist_entries":100000,"taste_basis":"explicit user genre preference","quality_used_for_taste":false,"manual_fields_preserved":true,"order_and_duplicates_preserved":true,"rb_write":false},
            "health":{"commands":["health scan","health offers","health budget"],"max_files":10000,"roots":"explicit local roots only","batch_files":16,"cache":"full file fact and tools SHA plus scanner report and spectrum PCM replay","resume":"checkpoint SHA in a fresh request and fresh output","spectrum":"first 60 seconds; bandwidth clues; authenticity unknown","offers":"Bandcamp/Beatport identity search links; exact product needs review","unknown_price_is_zero":false,"payment":false}
        });
        cover["workflows"]["audio"]["user_commands"] =
            json!(["audio file", "audio file-edit", "audio file-status"]);
        cover["workflows"]["audio"]["NCM"] = json!({"unpack":"bounded streaming Rust","Original":"decoded original exact bytes with separate metadata and retained artwork","transcode":"shared native conversion with NCM title/artist/album and cover","source_authenticity":"unknown"});
        cover["workflows"]["library"]["commands"] = json!([
            "library database export",
            "library database cover-pilot",
            "library assistant",
            "library playlist",
            "library m3u",
            "library csv",
            "library xml"
        ]);
        cover["workflows"]["library"]["manual_star_learning"] = json!({"opt_in":true,"other_objects_only":true,"minimum_examples_default":3,"quality_used_for_taste":false,"manual_write":false});
        cover["workflows"]["health"]["commands"] = json!([
            "health scan",
            "health verify",
            "health declared",
            "health offers",
            "health merchant-review",
            "health budget"
        ]);
        cover["workflows"]["health"]["encrypted"] = json!({"read_only_original":true,"decode":"NCM and existing dj-audio-bridge variants","measurement":"decoded original without transcode; full decode, PCM, spectrum, stored precision","explicit_keys":["key_file","key_database"],"client_discovery":false,"missing_key":"unmeasured; other selected files continue","binding":"original fact plus decoded fact and cryptographic receipt replay","source_authenticity":"unknown"});
        cover["workflows"]["health"]["declared"] = json!({"complete_object_accounting":true,"workers": "1_to_4_owned_native_children","blocked_paths":"unknown_not_scanned","source_content_binding":true,"cache":"SHA_bound_old_result_in_fresh_output"});
        cover["workflows"]["health"]["offers"]=json!("search discovery plus SHA-bound official public product page review; exact recording and final payable price may remain unknown");
        cover["workflows"]["library"]["input_formats"] = json!([
            "local file tags inventory",
            "sealed inventory JSON",
            "migration JSON",
            "UTF8 local M3U/M3U8",
            "UTF8 comma CSV with header",
            "rekordbox XML sharing export"
        ]);
        cover["library"] = huaidj_library_organize::cli(&[
            "library".into(),
            "capabilities".into(),
            "--json".into(),
        ])
        .1;
        cover["audio"] =
            huaidj_audio_prepare::cli(&["audio".into(), "capabilities".into(), "--json".into()]).1;
        (code, cover)
    } else if args.first().map(String::as_str) == Some("audio")
        && matches!(args.get(1).map(String::as_str), Some("plan" | "preview"))
    {
        let mut plan_args = vec!["prepare-plan".into()];
        plan_args.extend_from_slice(&args[2..]);
        let (code, mut value) = huaidj_library_inventory::cli(&plan_args);
        value["package_identity"] = package_identity();
        (code, value)
    } else if args.first().map(String::as_str) == Some("inventory") {
        let (code, mut value) = huaidj_library_inventory::cli(&args[1..]);
        value["package_identity"] = package_identity();
        (code, value)
    } else if args.first().map(String::as_str) == Some("purchase") {
        huaidj_purchase_budget::cli(&args)
    } else if args.starts_with(&["health".into(), "budget".into()]) {
        let mut budget_args = vec!["purchase".into(), "budget".into()];
        budget_args.extend_from_slice(&args[2..]);
        huaidj_purchase_budget::cli(&budget_args)
    } else if args.starts_with(&["health".into(), "declared".into()]) {
        huaidj_library_inventory::declared_health::cli(&args)
    } else if args.starts_with(&["health".into(), "offers".into()])
        || args.starts_with(&["health".into(), "merchant-review".into()])
    {
        huaidj_library_inventory::workflow::cli(&args)
    } else if args.starts_with(&["library".into(), "database".into()]) {
        huaidj_rekordbox_scope::cli(&args)
    } else if args.first().map(String::as_str) == Some("library")
        && matches!(
            args.get(1).map(String::as_str),
            Some("assistant" | "playlist" | "m3u" | "csv" | "xml")
        )
    {
        huaidj_library_inventory::workflow::cli(&args)
    } else if args.starts_with(&["library".into(), "owned".into()]) {
        huaidj_library_organize::owned_outputs::cli(&args)
    } else if args.first().map(String::as_str) == Some("library") {
        huaidj_library_organize::cli(&args)
    } else if matches!(args.first().map(String::as_str), Some("audio" | "health")) {
        huaidj_audio_prepare::cli(&args)
    } else {
        huaidj_cover_workflow::cli(args)
    };
    println!("{}", serde_json::to_string(&value).expect("JSON result"));
    if code != 0 {
        eprintln!("HuaiDJPrepare exit={code}; status={}; inspect stdout JSON for workflow results and side_effects; exit alone does not describe filesystem changes.", value["status"].as_str().unwrap_or("unknown"));
    }
    code
}
