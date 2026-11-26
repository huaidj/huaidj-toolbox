//! Configured original-library adapter. Original writes stay disabled.
use crate::{bound, closed, export_inner, no_journal, rehearsal, save, sha, Export, Pilot};
use anyhow::{anyhow, ensure, Context, Result};
use huaidj_audio_prepare::{declared_owned_dirs, validate_owned_output, ReadOnlyFile};
use huaidj_identity_cover::public_source::origin;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub fn database_from_settings(xml: &str) -> Result<PathBuf> {
    let marker = "name=\"masterDbDirectory\"";
    let matches = xml.match_indices(marker).collect::<Vec<_>>();
    ensure!(matches.len() == 1, "masterDbDirectory_missing_or_ambiguous");
    let tail = &xml[matches[0].0 + marker.len()..];
    let tag = &tail[..tail.find('>').context("settings_value")?];
    let value = &tag[tag.find("val=\"").context("settings_value")? + 5..];
    let value = &value[..value.find('"').context("settings_value")?];
    // Decode ampersand last, so a literal encoded entity stays literal.
    let value = value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    let db = PathBuf::from(value).join("master.db");
    huaidj_identity_cover::source_index::local_absolute(&db).map_err(|e| anyhow!(e))?;
    ensure!(
        db.components()
            .all(|c| !matches!(c, std::path::Component::ParentDir)),
        "settings_parent_traversal"
    );
    Ok(db)
}
pub fn configured_database() -> Result<PathBuf> {
    let (pin, db) = configured()?;
    pin.check().map_err(|e| anyhow!(e))?;
    Ok(db)
}
/// Fresh snapshots require the original-library closed gate before pinning
/// settings or hashing the database. A running writer must not become a vague
/// source_io failure, and this gate never closes or changes the application.
pub fn configured_snapshot_database() -> Result<PathBuf> {
    // Read-only discovery tolerates the resident background service
    // (`rekordboxAgent.exe`); the database bytes and sidecars are verified
    // around the read and every write path still requires a full exit.
    snapshot_after_closed(closed::require_readable, configured_database)
}
fn snapshot_after_closed(
    require_closed: impl FnOnce() -> Result<()>,
    resolve: impl FnOnce() -> Result<PathBuf>,
) -> Result<PathBuf> {
    require_closed()?;
    resolve()
}
pub(super) fn configured() -> Result<(ReadOnlyFile, PathBuf)> {
    let settings = PathBuf::from(std::env::var_os("APPDATA").context("APPDATA_unavailable")?)
        .join("Pioneer/rekordbox6/rekordbox3.settings");
    let pin = ReadOnlyFile::open(&settings).map_err(|e| anyhow!(e))?;
    let raw = pin.raw_limit(8 * 1024 * 1024).map_err(|e| anyhow!(e))?;
    let db = database_from_settings(std::str::from_utf8(&raw).context("settings_encoding")?)?;
    huaidj_identity_cover::source_index::no_links(&db).map_err(|e| anyhow!(e))?;
    pin.check().map_err(|e| anyhow!(e))?;
    Ok((pin, db))
}
fn owned(root: &Path, p: &Path) -> Result<()> {
    validate_owned_output(root, p).map_err(|e| anyhow!(e))?;
    huaidj_identity_cover::source_index::no_links(p).map_err(|e| anyhow!(e))?;
    Ok(())
}
fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .replace('/', "\\")
        .eq_ignore_ascii_case(&b.to_string_lossy().replace('/', "\\"))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PreviewRequest {
    schema: String,
    owned_workdir: PathBuf,
    output: PathBuf,
    signed_preview: PathBuf,
    signed_preview_sha256: String,
    track_ids: Vec<String>,
}
fn selected_tracks(root: &Path, dir: &Path, expected: &str, ids: &[String]) -> Result<Vec<Value>> {
    owned(root, dir)?;
    let (pin, receipt) = bound(&dir.join("preview-receipt.json"), expected)?;
    origin::verify_cover_preview(root, dir, &receipt, true)
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    ensure!(
        receipt["kind"] == "cover_queue",
        "saved_history_cover_preview_required"
    );
    let plan = PathBuf::from(receipt["plan"].as_str().context("plan")?);
    owned(root, &plan)?;
    let (plan_pin, q) = bound(&plan, receipt["plan_sha256"].as_str().context("plan_sha")?)?;
    ensure!(
        q["owned_workdir"] == json!(root) && q["history_context"].is_object(),
        "signed_scoped_history_required"
    );
    let wanted = ids.iter().cloned().collect::<BTreeSet<_>>();
    ensure!(
        !wanted.is_empty() && wanted.len() <= 3 && wanted.len() == ids.len(),
        "explicit_first_1_to_3_unique_targets_required"
    );
    let review_path = PathBuf::from(q["history_context"]["review"].as_str().context("review")?);
    owned(root, &review_path)?;
    let (review_pin, review) = bound(
        &review_path,
        q["history_context"]["review_sha256"]
            .as_str()
            .context("review_sha")?,
    )?;
    let all = q["tracks"].as_array().context("tracks")?;
    let mut selected = vec![];
    for id in wanted {
        let matches = all.iter().filter(|t| t["id"] == id).collect::<Vec<_>>();
        ensure!(matches.len() == 1, "target_outside_saved_reviewed_scope");
        let mut t = matches[0].clone();
        ensure!(
            (t["source_record"].is_object() && t.get("source_context").is_none())
                || (t["source_context"].is_object() && t.get("source_record").is_none()),
            "configured_exact_one_trusted_source_required"
        );
        let decisions = review["decisions"]
            .as_array()
            .context("decisions")?
            .iter()
            .filter(|d| d["track_id"] == id && d["uuid"] == t["uuid"] && d["decision"] == "correct")
            .collect::<Vec<_>>();
        ensure!(
            decisions.len() == 1,
            "exact_saved_correct_decision_required"
        );
        let r = huaidj_identity_cover::review::ArtworkReview::from_saved(&decisions[0]["value"])
            .map_err(|e| anyhow!(e))?;
        t["reviewed_identity"] = json!(r.identity());
        // The verified envelope checks original selection, protected metadata and excluded aliases.
        selected.push(t);
    }
    pin.check().map_err(|e| anyhow!(e))?;
    plan_pin.check().map_err(|e| anyhow!(e))?;
    review_pin.check().map_err(|e| anyhow!(e))?;
    Ok(selected)
}
// Public provenance is verified by selected_tracks first. Raw row drift is
// rejected before opening any image or audio, including manual field changes.
fn public_current_row_cas(t: &Value, current: &Value, original: &Value) -> Result<()> {
    let saved = original["tables"]["djmdContent"].as_array().context("public_source_catalog")?
        .iter().filter(|r| r["ID"] == t["id"] && r["UUID"] == t["uuid"]).collect::<Vec<_>>();
    ensure!(saved.len() == 1 && saved[0] == current, "current_public_saved_target_CAS");
    Ok(())
}
fn current_targets(tracks: &[Value], cat: &Value, share: &Path) -> Result<Vec<Value>> {
    let rows = cat["tables"]["djmdContent"]
        .as_array()
        .context("current_content")?;
    let mut result = vec![];
    for t in tracks {
        let target = rows
            .iter()
            .filter(|r| r["ID"] == t["id"] && r["UUID"] == t["uuid"])
            .collect::<Vec<_>>();
        ensure!(target.len() == 1, "current_target_ID_UUID_CAS");
        let target = target[0];
        ensure!(
            target["rb_local_deleted"] == 0
                && (target["ImagePath"].is_null() || target["ImagePath"] == ""),
            "current_target_no_longer_missing"
        );
        ensure!(
            same_path(
                Path::new(target["FolderPath"].as_str().context("target_audio")?),
                Path::new(t["audio"].as_str().context("saved_audio")?)
            ),
            "current_target_audio_path_CAS"
        );
        if t["source_context"].is_object() {
            ensure!(t.get("source_record").is_none(), "configured_source_ambiguous");
            ensure!(crate::active_path_count(rows, Path::new(t["audio"].as_str().context("public_audio")?)) == 1, "same_path_multiple_identities");
            let image = ReadOnlyFile::open(Path::new(t["artwork"].as_str().context("public_artwork")?)).map_err(|e| anyhow!(e))?;
            ensure!(image.fact()["sha256"] == t["artwork_sha256"], "current_public_artwork_CAS");
            image.check().map_err(|e| anyhow!(e))?;
            result.push(json!({"id":t["id"],"uuid":t["uuid"],"old_ImagePath":target["ImagePath"],"source_kind":"trusted_public_source","source_context":t["source_context"],"source_artwork_sha256":t["artwork_sha256"],"reviewed_identity":t["reviewed_identity"],"allowed_change":"djmdContent.ImagePath only","front_verified":false}));
            continue;
        }
        let s = &t["source_record"];
        ensure!(
            s["id"] != t["id"]
                && s["audio_sha256"] == t["audio_sha256"]
                && s["artwork_sha256"] == t["artwork_sha256"],
            "source_record_content_binding"
        );
        ensure!(
            same_path(
                Path::new(s["artwork_root"].as_str().context("source_artwork_root")?),
                share
            ),
            "configured_artwork_root_mismatch"
        );
        let source = rows
            .iter()
            .filter(|r| {
                r["ID"] == s["id"]
                    && r["UUID"] == s["uuid"]
                    && r["rb_local_deleted"] == 0
                    && r["FolderPath"] == target["FolderPath"]
                    && r["ImagePath"] == s["image_path_before"]
            })
            .collect::<Vec<_>>();
        ensure!(source.len() == 1, "current_source_ID_UUID_ImagePath_CAS");
        let rel = rehearsal::relative(&json!(s["image_path_before"]
            .as_str()
            .context("source_ImagePath")?
            .trim_start_matches(['/', '\\'])))?;
        ensure!(
            sha(&share.join(rel))? == t["artwork_sha256"],
            "current_source_artwork_CAS"
        );
        result.push(json!({"id":t["id"],"uuid":t["uuid"],"old_ImagePath":target["ImagePath"],"source_id":s["id"],"source_uuid":s["uuid"],"source_ImagePath":s["image_path_before"],"source_artwork_sha256":t["artwork_sha256"],"reviewed_identity":t["reviewed_identity"],"allowed_change":"djmdContent.ImagePath only","front_verified":false}));
    }
    Ok(result)
}
fn writer_holds(library: &Path) -> Result<Vec<String>> {
    let mut holds = vec![];
    for entry in fs::read_dir(library)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.ends_with(".lock") && (name.contains("writer") || name.contains("mixtape")) {
            holds.push(format!("existing_writer_lock:{name}"));
        }
    }
    holds.sort();
    Ok(holds)
}
pub(super) fn preview(q: PreviewRequest) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.configured-cover-preview-request.v1",
        "configured_preview_schema"
    );
    let tracks = selected_tracks(
        &q.owned_workdir,
        &q.signed_preview,
        &q.signed_preview_sha256,
        &q.track_ids,
    )?;
    let (settings, db) = configured()?;
    let library = db.parent().context("configured_library")?;
    let share = library.join("share");
    ensure!(share.is_dir(), "configured_share_missing");
    owned(&q.owned_workdir, &q.output)?;
    ensure!(
        !q.output.exists() && !q.output.starts_with(library) && !library.starts_with(&q.output),
        "configured_output_overlap"
    );
    closed::require_closed()?;
    no_journal(&db)?;
    let db_pin = ReadOnlyFile::open(&db).map_err(|e| anyhow!(e))?;
    let before_sha = db_pin.fact()["sha256"]
        .as_str()
        .context("database_sha")?
        .to_owned();
    let _root = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    fs::create_dir(&q.output)?;
    let _output = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    let exported = export_inner(
        Export {
            schema: "mixtape.database-export-request.v1".into(),
            database: db.clone(),
            database_sha256: before_sha.clone(),
            owned_workdir: q.owned_workdir.clone(),
            output: q.output.join("current-catalog"),
            pin_media: false,
        },
        false,
    )?;
    let catalog = PathBuf::from(exported["catalog"].as_str().context("catalog")?);
    let (catalog_pin, cat) = bound(
        &catalog,
        exported["catalog_sha256"].as_str().context("catalog_sha")?,
    )?;
    let (_, saved_receipt) = bound(
        &q.signed_preview.join("preview-receipt.json"),
        &q.signed_preview_sha256,
    )?;
    let (_, saved_plan) = bound(
        Path::new(saved_receipt["plan"].as_str().context("saved_plan")?),
        saved_receipt["plan_sha256"]
            .as_str()
            .context("saved_plan_sha")?,
    )?;
    let has_public = tracks.iter().any(|t| t["source_context"].is_object());
    if has_public {
        let (_, original) = bound(Path::new(saved_plan["source_catalog"]["path"].as_str().context("public_source_catalog_path")?), saved_plan["source_catalog"]["sha256"].as_str().context("public_source_catalog_SHA")?)?;
        for t in tracks.iter().filter(|t| t["source_context"].is_object()) {
            let current = cat["tables"]["djmdContent"].as_array().context("public_current_rows")?.iter().find(|r| r["ID"] == t["id"] && r["UUID"] == t["uuid"]).context("current_public_target_missing")?;
            public_current_row_cas(t, current, &original)?;
        }
    }
    let changes = current_targets(&tracks, &cat, &share)?;
    let manifest = rehearsal::tree(library)?;
    save(&q.output.join("library-manifest.json"), &json!(manifest))?;
    let mut pilot = json!({"schema":"mixtape.isolated-cover-pilot-request.v1","owned_workdir":q.owned_workdir,"output":q.output.join("not-executed"),"snapshot":q.output.join("current-catalog/master.db"),"snapshot_sha256":before_sha,"catalog":catalog,"catalog_sha256":exported["catalog_sha256"],"ffmpeg":saved_plan["ffmpeg"],"ffmpeg_sha256":saved_plan["ffmpeg_sha256"],"tracks":tracks});
    if has_public {
        pilot["schema"] = json!("mixtape.isolated-cover-pilot-request.v3");
        pilot["source_catalog"] = saved_plan["source_catalog"].clone();
        origin::seal_public_pilot(&q.owned_workdir, &mut pilot).map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    }
    let _: Pilot = serde_json::from_value(pilot.clone())?;
    save(&q.output.join("pilot-plan.json"), &pilot)?;
    let mut holds = writer_holds(library)?;
    holds.extend(
        [
            "actual_Idle_and_no_unsaved_NOT_VERIFIED",
            "exact_original_write_authority_NOT_GRANTED",
            "fresh_original_backup_restore_NOT_ACCEPTED",
            "original_GUI_reopen_NOT_RUN",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    // Repeat full metadata CAS to bind one stable observation, without reading any audio.
    ensure!(
        rehearsal::tree(library)? == manifest,
        "current_auxiliary_changed_during_preflight"
    );
    settings.check().map_err(|e| anyhow!(e))?;
    db_pin.check().map_err(|e| anyhow!(e))?;
    catalog_pin.check().map_err(|e| anyhow!(e))?;
    closed::require_closed()?;
    no_journal(&db)?;
    let mut result = json!({"schema":"mixtape.configured-cover-preview.v1","status":"preview_original_write_held","root":q.owned_workdir,"operation":q.output,"configured_database":db,"configured_library":library,"configured_share":share,"settings_fact":settings.fact(),"database_sha256":before_sha,"signed_history_preview":q.signed_preview,"signed_history_preview_sha256":q.signed_preview_sha256,"pilot":q.output.join("pilot-plan.json"),"pilot_sha256":sha(&q.output.join("pilot-plan.json"))?,"library_manifest":q.output.join("library-manifest.json"),"library_manifest_sha256":sha(&q.output.join("library-manifest.json"))?,"whole_database_before":cat["fingerprint"],"changes":changes,"backup_scope":"complete database parent recursively including share, auxiliary files and empty directories; external audio excluded","backup_entries":manifest.len(),"holds":holds,"audio_read_attempts":0,"formal_write_enabled":false,"original_library_write":false,"source_write":false,"rb_UI_accepted":false});
    origin::seal_configured_preview(&q.owned_workdir, &q.output, &mut result)
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    save(&q.output.join("configured-preview.json"), &result)?;
    Ok(result)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DryRunRequest {
    schema: String,
    owned_workdir: PathBuf,
    preview: PathBuf,
    preview_sha256: String,
    output: PathBuf,
    #[serde(default)]
    cancel_marker: Option<PathBuf>,
}
fn cancellation(root:&Path, marker:Option<&Path>)->Result<()> {
    if let Some(marker)=marker {
        owned(root,marker)?;
        if marker.exists() {
            let pin=ReadOnlyFile::open(marker).map_err(|e|anyhow!(e))?;
            let v=pin.json().map_err(|e|anyhow!(e))?;
            pin.check().map_err(|e|anyhow!(e))?;
            ensure!(v["cancel_requested"].is_boolean(),"configured_cancel_marker_schema");
            ensure!(v["cancel_requested"]!=true,"configured_cancel_requested");
        }
    }
    Ok(())
}
pub(super) fn dry_run(q: DryRunRequest) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.configured-cover-dry-run-request.v1",
        "configured_dry_run_schema"
    );
    owned(&q.owned_workdir, &q.preview)?;
    owned(&q.owned_workdir, &q.output)?;
    cancellation(&q.owned_workdir,q.cancel_marker.as_deref())?;
    let (preview_pin, v) = bound(
        &q.preview.join("configured-preview.json"),
        &q.preview_sha256,
    )?;
    origin::verify_configured_preview(&q.owned_workdir, &q.preview, &v)
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    let (settings, db) = configured()?;
    ensure!(
        json!(db) == v["configured_database"] && settings.fact() == v["settings_fact"],
        "configured_settings_CAS"
    );
    let library = db.parent().context("library")?;
    ensure!(
        !q.output.exists()
            && !q.output.starts_with(library)
            && !q.output.starts_with(&q.preview)
            && !q.preview.starts_with(&q.output),
        "dry_run_output_overlap"
    );
    let (manifest_pin, m) = bound(
        Path::new(v["library_manifest"].as_str().context("manifest")?),
        v["library_manifest_sha256"]
            .as_str()
            .context("manifest_sha")?,
    )?;
    let manifest = m.as_array().context("manifest_array")?;
    let (pilot_pin, p) = bound(
        Path::new(v["pilot"].as_str().context("pilot")?),
        v["pilot_sha256"].as_str().context("pilot_sha")?,
    )?;
    let mut p: Pilot = serde_json::from_value(p)?;
    ensure!(
        p.owned_workdir == q.owned_workdir && p.snapshot_sha256 == v["database_sha256"],
        "dry_run_pilot_binding"
    );
    closed::require_closed()?;
    no_journal(&db)?;
    let db_pin = ReadOnlyFile::open(&db).map_err(|e| anyhow!(e))?;
    ensure!(
        db_pin.fact()["sha256"] == v["database_sha256"] && rehearsal::tree(library)? == *manifest,
        "fresh_original_library_CAS"
    );
    let _root = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    fs::create_dir(&q.output)?;
    let _output = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    let clone = q
        .output
        .join("isolated")
        .join(library.file_name().context("configured_basename")?);
    fs::create_dir_all(&clone)?;
    let _clone = declared_owned_dirs(&q.owned_workdir, &clone).map_err(|e| anyhow!(e))?;
    rehearsal::copy_new(&db, &clone.join("master.db"))?;
    rehearsal::copy_tree_checked(library, &clone, manifest,||cancellation(&q.owned_workdir,q.cancel_marker.as_deref()))?;
    ensure!(
        rehearsal::tree(&clone)? == *manifest
            && sha(&clone.join("master.db"))? == v["database_sha256"],
        "complete_clone_readback"
    );
    db_pin.check().map_err(|e| anyhow!(e))?;
    ensure!(
        rehearsal::tree(library)? == *manifest,
        "original_changed_during_clone"
    );
    let operation = q.output.join("operation");
    fs::create_dir(&operation)?;
    p.snapshot = clone.join("master.db");
    p.output = operation.join("staged-library");
    for t in &mut p.tracks {
        if let Some(source) = t.source_record.as_mut() {
            source.artwork_root = clone.join("share");
        } else {
            ensure!(t.source_context.is_some(), "exact_saved_source_required");
        }
    }
    // The original signed preflight was verified before copying. Rebind only
    // the new owned snapshot/output, retaining every original public proof.
    if p.tracks.iter().any(|t| t.source_context.is_some()) {
        let mut request = serde_json::to_value(&p)?;
        origin::seal_public_pilot(&q.owned_workdir, &mut request).map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
        p = serde_json::from_value(request)?;
    }
    let ffmpeg = p.ffmpeg.clone();
    let tool = ReadOnlyFile::open(&ffmpeg).map_err(|e| anyhow!(e))?;
    let staged = crate::pilot(p)?;
    // Cancellation never interrupts the transaction/restore core midway.
    cancellation(&q.owned_workdir,q.cancel_marker.as_deref())?;
    let mut audio = vec![];
    for u in staged["updates"].as_array().context("updates")? {
        let path = PathBuf::from(u["audio"].as_str().context("audio")?);
        let pin = ReadOnlyFile::open(&path).map_err(|e| anyhow!(e))?;
        ensure!(
            pin.fact()["sha256"] == u["source_sha256"],
            "dry_run_audio_CAS"
        );
        audio.push((path, pin, u["pcm_before_sha256"].clone()));
    }
    let installed = rehearsal::install(
        &q.owned_workdir,
        &clone.join("master.db"),
        &operation,
        v["database_sha256"].as_str().context("before_sha")?,
        &staged,
        || {
            tool.check().map_err(|e| anyhow!(e))?;
            for (path, pin, pcm) in &audio {
                pin.check().map_err(|e| anyhow!(e))?;
                ensure!(
                    json!(huaidj_conversion_core::native::decoded_pcm_hash(
                        &ffmpeg, path
                    )?) == *pcm,
                    "configured_dry_run_PCM_CAS"
                );
                pin.check().map_err(|e| anyhow!(e))?;
            }
            Ok(())
        },
    )?;
    settings.check().map_err(|e| anyhow!(e))?;
    db_pin.check().map_err(|e| anyhow!(e))?;
    preview_pin.check().map_err(|e| anyhow!(e))?;
    pilot_pin.check().map_err(|e| anyhow!(e))?;
    manifest_pin.check().map_err(|e| anyhow!(e))?;
    ensure!(
        rehearsal::tree(library)? == *manifest,
        "original_changed_during_dry_run"
    );
    closed::require_closed()?;
    no_journal(&db)?;
    let result = json!({"schema":"mixtape.configured-cover-dry-run-result.v1","status":"completed_configured_isolated_dry_run","preview":q.preview,"preview_sha256":q.preview_sha256,"configured_database":db,"original_database_sha256":v["database_sha256"],"complete_original_manifest_unchanged":true,"clone_database":clone.join("master.db"),"operation":operation,"shared_transaction":installed,"original_write_holds":v["holds"],"fresh_original_backup_accepted":false,"source_write":false,"original_library_write":false,"formal_write_enabled":false,"rb_UI_accepted":false});
    save(&q.output.join("dry-run-result.json"), &result)?;
    Ok(result)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StatusRequest { schema:String, owned_workdir:PathBuf, run:PathBuf, run_sha256:String }
pub(super) fn status(q:StatusRequest)->Result<Value> {
    ensure!(q.schema=="mixtape.configured-cover-status-request.v1","configured_status_schema");
    owned(&q.owned_workdir,&q.run)?;
    let preflight=q.run.join("configured-preview.json");
    if preflight.is_file() {
        let (pin,v)=bound(&preflight,&q.run_sha256)?;
        origin::verify_configured_preview(&q.owned_workdir,&q.run,&v).map_err(|e|anyhow!("{}:{}",e.reason,e.stage))?;
        pin.check().map_err(|e|anyhow!(e))?;
        return Ok(json!({"schema":"mixtape.configured-cover-status.v1","status":"saved_preflight_current_original_CAS_not_rechecked","operation":q.run,"run_sha256":q.run_sha256,"changes":v["changes"],"holds":v["holds"],"audio_read_attempts":0,"formal_write_enabled":false,"original_library_write":false,"whole_assets_current_verified":false}));
    }
    let (pin,v)=bound(&q.run.join("rehearsal-result.json"),&q.run_sha256)?;
    let original=v["original_library_write"]==true;
    origin::verify_library_transaction(&q.owned_workdir,&q.run,&v,original).map_err(|e|anyhow!("{}:{}",e.reason,e.stage))?;
    let (prepared_pin,p)=bound(&q.run.join("rehearsal-prepared.json"),v["prepared_sha256"].as_str().context("prepared_sha")?)?;
    origin::verify_library_transaction(&q.owned_workdir,&q.run,&p,original).map_err(|e|anyhow!("{}:{}",e.reason,e.stage))?;
    let db=PathBuf::from(v["database"].as_str().context("status_database")?);
    if original {ensure!(configured_database()?==db,"status_original_configured_binding");}else{owned(&q.owned_workdir,&db)?;}
    ensure!(p["database"]==v["database"],"status_database_binding");
    if original {
        pin.check().map_err(|e|anyhow!(e))?;prepared_pin.check().map_err(|e|anyhow!(e))?;
        return Ok(json!({"schema":"mixtape.configured-cover-status.v1","status":"saved_original_transaction_current_CAS_and_UI_not_rechecked","operation":q.run,"run_sha256":q.run_sha256,"changes":v["changes"],"saved_transaction_original_write":true,"audio_read_attempts":0,"original_library_write":false,"whole_assets_current_verified":false,"rb_UI_accepted":false,"metadata_only":true}));
    }
    let current=sha(&db)?;
    let state=if json!(current)==v["database_after_sha256"] {"saved_owned_commit_database_bytes_current"} else if json!(current)==p["before_sha256"] {"saved_owned_restore_database_bytes_current"} else {"owned_database_changed_preserved"};
    pin.check().map_err(|e|anyhow!(e))?; prepared_pin.check().map_err(|e|anyhow!(e))?;
    Ok(json!({"schema":"mixtape.configured-cover-status.v1","status":state,"operation":q.run,"run_sha256":q.run_sha256,"changes":v["changes"],"database_sha256":current,"audio_read_attempts":0,"formal_write_enabled":false,"original_library_write":false,"whole_assets_current_verified":false,"metadata_only":true}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn busy_snapshot_is_rejected_before_any_settings_or_database_read() {
        let error = snapshot_after_closed(
            || Err(anyhow!("rekordbox_running_current_state_unknown")),
            || panic!("a busy discovery must not open configured files"),
        ).unwrap_err();
        assert_eq!(error.to_string(), "rekordbox_running_current_state_unknown");
    }
    #[test]
    fn exact_config_decodes_entities_and_rejects_ambiguous_or_remote_paths() {
        assert_eq!(
            database_from_settings(r#"<VALUE name="masterDbDirectory" val="C:/owned/A&amp;B"/>"#)
                .unwrap(),
            PathBuf::from("C:/owned/A&B/master.db")
        );
        for xml in [
            "",
            r#"<VALUE name="masterDbDirectory" val="C:/a"/><VALUE name="masterDbDirectory" val="C:/b"/>"#,
            r#"<VALUE name="masterDbDirectory" val="\\server\share"/>"#,
            r#"<VALUE name="masterDbDirectory" val="relative"/>"#,
        ] {
            assert!(database_from_settings(xml).is_err());
        }
    }
    #[test]
    fn cancellation_is_explicit_owned_and_never_interrupts_a_transaction() {
        let root=std::env::temp_dir().join(format!("huaidj-configured-cancel-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));fs::create_dir(&root).unwrap();
        let marker=root.join("cancel.json");cancellation(&root,Some(&marker)).unwrap();
        save(&marker,&json!({"cancel_requested":true})).unwrap();
        assert_eq!(cancellation(&root,Some(&marker)).unwrap_err().to_string(),"configured_cancel_requested");
        assert!(cancellation(&root,Some(Path::new("C:/outside/cancel.json"))).is_err());
        let source=root.join("source");let target=root.join("target");fs::create_dir(&source).unwrap();fs::create_dir(&target).unwrap();fs::write(source.join("a"),b"a").unwrap();
        let manifest=rehearsal::tree(&source).unwrap();
        assert_eq!(rehearsal::copy_tree_checked(&source,&target,&manifest,||cancellation(&root,Some(&marker))).unwrap_err().to_string(),"configured_cancel_requested");
        assert!(!target.join("a").exists());
    }
    #[test]
    fn current_targets_reject_changed_identity_existing_image_and_source_before_media() {
        let t = json!({"id":"1","uuid":"u1","audio":"C:/owned/a.wav","audio_sha256":"a","artwork_sha256":"b","source_record":{"id":"2","uuid":"u2","audio_sha256":"a","artwork_sha256":"b","artwork_root":"C:/owned/share","image_path_before":"/PIONEER/artwork.jpg"}});
        let row = json!({"ID":"1","UUID":"wrong","FolderPath":"C:/owned/a.wav","ImagePath":null,"rb_local_deleted":0});
        let mut cat = json!({"tables":{"djmdContent":[row]}});
        assert_eq!(
            current_targets(&[t.clone()], &cat, Path::new("C:/owned/share"))
                .unwrap_err()
                .to_string(),
            "current_target_ID_UUID_CAS"
        );
        cat["tables"]["djmdContent"][0]["UUID"] = json!("u1");
        cat["tables"]["djmdContent"][0]["ImagePath"] = json!("user-new.jpg");
        assert_eq!(
            current_targets(&[t.clone()], &cat, Path::new("C:/owned/share"))
                .unwrap_err()
                .to_string(),
            "current_target_no_longer_missing"
        );
        cat["tables"]["djmdContent"][0]["ImagePath"] = Value::Null;
        assert_eq!(
            current_targets(&[t], &cat, Path::new("C:/owned/share"))
                .unwrap_err()
                .to_string(),
            "current_source_ID_UUID_ImagePath_CAS"
        );
    }
    #[test]
    fn current_public_target_requires_original_row_and_image_CAS() {
        let root=std::env::temp_dir().join(format!("huaidj-public-config-CAS-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap(); let art=root.join("source.jpg");fs::write(&art,b"original-public-bytes").unwrap();
        let t=json!({"id":"1","uuid":"u1","audio":"C:/owned/a.mp3","audio_sha256":"a","artwork":art,"artwork_sha256":sha(&art).unwrap(),"source_context":{"path":"signature-checked-upstream","sha256":"proof"},"reviewed_identity":"source image; role=source_image"});
        let row=json!({"ID":"1","UUID":"u1","FolderPath":"C:/owned/a.mp3","ImagePath":null,"rb_local_deleted":0,"Title":"Keep raw title","Rating":4});
        let original=json!({"tables":{"djmdContent":[row.clone()]}});let mut cat=original.clone();
        // The current adapter rejects a public context even after its upstream proof is checked.
        let accepted=current_targets(&[t.clone()],&cat,&root).unwrap();
        assert_eq!(accepted[0]["source_kind"],"trusted_public_source");
        let mut changed=row.clone();changed["Title"]=json!("different recording");cat["tables"]["djmdContent"][0]=changed;
        // A new public helper must compare all saved raw target fields before opening image bytes.
        assert_eq!(public_current_row_cas(&t, &cat["tables"]["djmdContent"][0], &original).unwrap_err().to_string(), "current_public_saved_target_CAS");
        assert!(public_current_row_cas(&t, &row, &original).is_ok());
        fs::write(&art,b"changed image").unwrap();
        assert!(current_targets(&[t],&original,&root).is_err());
    }
    #[test]
    fn old_writer_files_are_reported_and_preserved() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-config-locks-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("master.db.huaidj-writer.lock"), b"old-owner").unwrap();
        fs::write(root.join("huaidj-artwork-writer.lock"), b"").unwrap();
        assert_eq!(writer_holds(&root).unwrap().len(), 2);
        assert_eq!(
            fs::read(root.join("master.db.huaidj-writer.lock")).unwrap(),
            b"old-owner"
        );
    }
    #[test]
    fn configured_signature_never_authorizes_original_or_other_scope() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-config-sign-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("preview");
        fs::create_dir_all(&dir).unwrap();
        let mut v = json!({"schema":"mixtape.configured-cover-preview.v1","root":root,"operation":dir,"original_library_write":false,"formal_write_enabled":false});
        origin::seal_configured_preview(&root, &dir, &mut v).unwrap();
        origin::verify_configured_preview(&root, &dir, &v).unwrap();
        v["formal_write_enabled"] = json!(true);
        assert!(origin::verify_configured_preview(&root, &dir, &v).is_err());
        assert!(origin::seal_configured_preview(&root, &dir, &mut v).is_err());
    }
}
