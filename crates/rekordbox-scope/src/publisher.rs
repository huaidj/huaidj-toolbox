//! Exact configured target adapter. Release policy is closed; input flags are not authority.
use crate::{bound, closed, configured, no_journal, open, rehearsal, save, sha, Pilot};
use anyhow::{anyhow, ensure, Context, Result};
use huaidj_audio_prepare::{declared_owned_dirs, validate_owned_output, ReadOnlyFile};
use huaidj_identity_cover::public_source::origin;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

// Intentionally not an environment/JSON/CLI option. Changing release policy needs separate review.
const ORIGINAL_PUBLICATION_ENABLED: bool = false;
pub fn status() -> Value {
    json!({"schema":"mixtape.configured-publisher-policy.v1","status":"implemented_policy_off",
        "adapter_implemented":true,"shared_transaction":true,"original_publication_enabled":ORIGINAL_PUBLICATION_ENABLED,
        "input_flags_grant_authority":false,"original_library_write":false,"rb_UI_accepted":false,
        "required":["trusted exact target authorization","current Idle/no unsaved lifecycle","fresh closed full backup with isolated restoration","compatible writer locks with ownership resolved","current settings/database/assets/ID/UUID CAS","independent fields/PCM readback","reopen UI acceptance"]})
}
pub(super) fn require_policy() -> Result<()> {
    ensure!(
        ORIGINAL_PUBLICATION_ENABLED,
        "configured_original_publication_policy_off"
    );
    Ok(())
}
// Only a trusted host can supply this value; never Deserialize it from a request.
pub struct HostAuthorization {
    pub database: PathBuf,
    pub preview_sha: String,
    pub exact_changes: Vec<Value>,
    pub idle_no_unsaved: bool,
    pub lock_ownership_resolved: bool,
    pub reopen_available: bool,
    pub expires_unix_seconds: u64,
}
static HOST_GRANT: Mutex<Option<HostAuthorization>> = Mutex::new(None);
fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
/// Trust boundary for a reviewed host embedding this Rust service. Never call from request data.
/// The host must independently obtain human target authority and observed lifecycle evidence.
/// Current release policy rejects registration before reading configuration; CLI/env has no setter.
pub fn register_trusted_host_authorization(grant: HostAuthorization) -> Result<()> {
    require_policy()?;
    let time = now()?;
    ensure!(
        grant.expires_unix_seconds > time
            && grant.expires_unix_seconds <= time + 600
            && grant.idle_no_unsaved
            && grant.lock_ownership_resolved
            && grant.reopen_available,
        "publisher_host_evidence_not_fresh"
    );
    ensure!(
        grant.preview_sha.len() == 64
            && grant.preview_sha.bytes().all(|c| c.is_ascii_hexdigit())
            && !grant.exact_changes.is_empty()
            && grant.exact_changes.len() <= 3,
        "publisher_host_scope"
    );
    let mut ids = BTreeSet::new();
    for ch in &grant.exact_changes {
        ensure!(
            ch["uuid"].is_string()
                && ch.get("old_ImagePath").is_some()
                && ids.insert(ch["id"].as_str().context("grant_id")?),
            "publisher_host_exact_identities"
        );
    }
    ensure!(
        grant.database == configured::configured_database()?,
        "publisher_host_configured_target"
    );
    closed::require_closed()?;
    no_journal(&grant.database)?;
    let mut slot = HOST_GRANT
        .lock()
        .map_err(|_| anyhow!("publisher_host_grant_lock"))?;
    ensure!(slot.is_none(), "publisher_host_grant_already_present");
    *slot = Some(grant);
    Ok(())
}
fn host_authorization() -> Result<HostAuthorization> {
    let grant = HOST_GRANT
        .lock()
        .map_err(|_| anyhow!("publisher_host_grant_lock"))?
        .take()
        .context("trusted_original_target_authority_not_granted")?;
    ensure!(
        grant.expires_unix_seconds > now()?,
        "publisher_host_authority_expired"
    );
    Ok(grant)
}
pub(super) struct TargetAuthority {
    database: PathBuf,
    before_sha: String,
    exact_changes: Vec<Value>,
    expires_unix_seconds: Option<u64>,
    // Synthetic transaction tests own a separate fixture tree. This field and
    // its path-scoped gate do not exist in release executables.
    #[cfg(test)]
    owned_test_root: Option<PathBuf>,
}
impl TargetAuthority {
    pub(super) fn validate_restore(&self, db: &Path, changes: &Value) -> Result<()> {
        self.validate(db, None, None)?;
        let changes = changes.as_array().context("restore_authorized_changes")?;
        ensure!(
            !changes.is_empty() && changes.len() <= 3 && changes.len() == self.exact_changes.len(),
            "restore_exact_authorized_range"
        );
        for ch in changes {
            ensure!(
                self.exact_changes.iter().any(|a| a["id"] == ch["id"]
                    && a["uuid"] == ch["uuid"]
                    && a["old_ImagePath"] == ch["old_ImagePath"]),
                "restore_target_not_authorized"
            );
        }
        Ok(())
    }
    pub(super) fn validate(
        &self,
        db: &Path,
        expected: Option<&str>,
        staged: Option<&Value>,
    ) -> Result<()> {
        if let Some(expiry) = self.expires_unix_seconds {
            ensure!(expiry > now()?, "publisher_host_authority_expired");
        }
        ensure!(
            db == self.database && db.file_name().is_some_and(|n| n == "master.db"),
            "publisher_exact_database_authority"
        );
        huaidj_identity_cover::source_index::local_absolute(db).map_err(|e| anyhow!(e))?;
        huaidj_identity_cover::source_index::no_links(db).map_err(|e| anyhow!(e))?;
        if let Some(expected) = expected {
            ensure!(
                expected == self.before_sha,
                "publisher_authorized_snapshot_CAS"
            );
        }
        if let Some(staged) = staged {
            let updates = staged["updates"].as_array().context("publisher_updates")?;
            ensure!(
                !updates.is_empty()
                    && updates.len() <= 3
                    && updates.len() == self.exact_changes.len(),
                "publisher_first_1_to_3_only"
            );
            let c = open(db, false)?;
            let mut seen = BTreeSet::new();
            for u in updates {
                ensure!(
                    seen.insert(u["id"].as_str().context("publisher_id")?),
                    "publisher_duplicate_target"
                );
                let approved = self
                    .exact_changes
                    .iter()
                    .find(|a| a["id"] == u["id"] && a["uuid"] == u["uuid"])
                    .context("publisher_target_not_authorized")?;
                let old: Option<String> = c.query_row("SELECT ImagePath FROM djmdContent WHERE ID=?1 AND UUID=?2 AND rb_local_deleted=0",rusqlite::params![u["id"].as_str(),u["uuid"].as_str()],|r|r.get(0))?;
                ensure!(
                    json!(old) == approved["old_ImagePath"]
                        && approved["new_ImagePath"] == u["new_ImagePath"],
                    "publisher_exact_ImagePath_authority"
                );
            }
        }
        #[cfg(not(test))]
        closed::require_closed()?;
        #[cfg(test)]
        if let Some(root) = &self.owned_test_root {
            validate_owned_output(root, db).map_err(|e| anyhow!(e))?;
        } else {
            closed::require_closed()?;
        }
        no_journal(db)
    }
    #[cfg(test)]
    pub(super) fn owned_test(root: &Path, db: &Path, staged: &Value) -> Self {
        validate_owned_output(root, db).unwrap();
        let c = open(db, false).unwrap();
        let changes=staged["updates"].as_array().unwrap().iter().map(|u| {
            let old:Option<String>=c.query_row("SELECT ImagePath FROM djmdContent WHERE ID=?1",[u["id"].as_str().unwrap()],|r|r.get(0)).unwrap();
            json!({"id":u["id"],"uuid":u["uuid"],"old_ImagePath":old,"new_ImagePath":u["new_ImagePath"]})
        }).collect();
        Self {
            database: db.into(),
            before_sha: sha(db).unwrap(),
            exact_changes: changes,
            expires_unix_seconds: None,
            owned_test_root: Some(root.into()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    schema: String,
    owned_workdir: PathBuf,
    output: PathBuf,
    preview: PathBuf,
    preview_sha256: String,
}
pub(super) fn publish(q: Request) -> Result<Value> {
    require_policy()?;
    execute(q, host_authorization()?)
}
fn execute(q: Request, grant: HostAuthorization) -> Result<Value> {
    let (settings, db) = configured::configured()?;
    // 写入门：发布直接写真机曲库。只有已验证家族（rekordbox 6）放行。
    {
        let probe = open(&db, false)?;
        crate::version::require_write_verified(
            &probe,
            &crate::version::installed_app_version(),
        )?;
    }
    execute_target(q, grant, settings, db)
}
fn execute_target(
    q: Request,
    grant: HostAuthorization,
    settings: ReadOnlyFile,
    db: PathBuf,
) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.configured-cover-publish-request.v1",
        "configured_publish_schema"
    );
    validate_owned_output(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    validate_owned_output(&q.owned_workdir, &q.preview).map_err(|e| anyhow!(e))?;
    let (preview_pin, v) = bound(
        &q.preview.join("configured-preview.json"),
        &q.preview_sha256,
    )?;
    origin::verify_configured_preview(&q.owned_workdir, &q.preview, &v)
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    ensure!(
        json!(db) == v["configured_database"] && settings.fact() == v["settings_fact"],
        "publisher_settings_CAS"
    );
    ensure!(
        grant.database == db
            && grant.preview_sha == q.preview_sha256
            && json!(grant.exact_changes) == v["changes"]
            && grant.idle_no_unsaved
            && grant.lock_ownership_resolved
            && grant.reopen_available,
        "publisher_trusted_lifecycle_or_target_missing"
    );
    let library = db.parent().context("publisher_library")?;
    ensure!(
        !q.output.exists()
            && !q.output.starts_with(library)
            && !library.starts_with(&q.output)
            && !q.output.starts_with(&q.preview)
            && !q.preview.starts_with(&q.output),
        "publisher_output_overlap"
    );
    let (manifest_pin, manifest) = bound(
        Path::new(v["library_manifest"].as_str().context("manifest")?),
        v["library_manifest_sha256"]
            .as_str()
            .context("manifest_sha")?,
    )?;
    let (pilot_pin, p) = bound(
        Path::new(v["pilot"].as_str().context("pilot")?),
        v["pilot_sha256"].as_str().context("pilot_sha")?,
    )?;
    let mut p: Pilot = serde_json::from_value(p)?;
    ensure!(
        p.snapshot == q.preview.join("current-catalog/master.db")
            && p.snapshot_sha256 == v["database_sha256"]
            && p.owned_workdir == q.owned_workdir,
        "publisher_pilot_binding"
    );
    closed::require_closed()?;
    no_journal(&db)?;
    ensure!(
        sha(&db)? == v["database_sha256"] && json!(rehearsal::tree(library)?) == manifest,
        "publisher_whole_original_CAS"
    );
    let _root = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    fs::create_dir(&q.output)?;
    let _output = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    p.output = q.output.join("staged-library");
    let ffmpeg = p.ffmpeg.clone();
    let tool = ReadOnlyFile::open(&ffmpeg).map_err(|e| anyhow!(e))?;
    let staged = crate::pilot(p)?;
    let mut audio = vec![];
    for u in staged["updates"].as_array().context("updates")? {
        let path = PathBuf::from(u["audio"].as_str().context("audio")?);
        let pin = ReadOnlyFile::open(&path).map_err(|e| anyhow!(e))?;
        ensure!(
            pin.fact()["sha256"] == u["source_sha256"],
            "publisher_audio_CAS"
        );
        audio.push((path, pin, u["pcm_before_sha256"].clone()));
    }
    // Bind the generated namespace to the exact reviewed original targets before entry to the core.
    let mut changes = grant.exact_changes;
    for ch in &mut changes {
        let u = staged["updates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["id"] == ch["id"] && u["uuid"] == ch["uuid"])
            .context("publisher_staged_target")?;
        ch["new_ImagePath"] = u["new_ImagePath"].clone();
    }
    let authority = TargetAuthority {
        database: db.clone(),
        before_sha: v["database_sha256"].as_str().context("before_sha")?.into(),
        exact_changes: changes,
        expires_unix_seconds: Some(grant.expires_unix_seconds),
        #[cfg(test)]
        owned_test_root: None,
    };
    let installed = rehearsal::install_target(
        &q.owned_workdir,
        &db,
        &q.output,
        &authority.before_sha,
        &staged,
        Some(&authority),
        || {
            tool.check().map_err(|e| anyhow!(e))?;
            for (path, pin, pcm) in &audio {
                pin.check().map_err(|e| anyhow!(e))?;
                ensure!(
                    json!(huaidj_conversion_core::native::decoded_pcm_hash(
                        &ffmpeg, path
                    )?) == *pcm,
                    "publisher_PCM_readback"
                );
                pin.check().map_err(|e| anyhow!(e))?;
            }
            settings.check().map_err(|e| anyhow!(e))?;
            preview_pin.check().map_err(|e| anyhow!(e))?;
            manifest_pin.check().map_err(|e| anyhow!(e))?;
            pilot_pin.check().map_err(|e| anyhow!(e))?;
            closed::require_closed()?;
            Ok(())
        },
    )?;
    let result = json!({"schema":"mixtape.configured-cover-publish-result.v1","status":"published_reopen_UI_pending","operation":q.output,"transaction":installed,"original_library_write":true,"rb_UI_accepted":false});
    save(&q.output.join("publish-result.json"), &result)?;
    Ok(result)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RestoreRequest {
    schema: String,
    owned_workdir: PathBuf,
    operation: PathBuf,
    output: PathBuf,
}
pub(super) fn restore(q: RestoreRequest) -> Result<Value> {
    require_policy()?;
    let grant = host_authorization()?;
    ensure!(
        q.schema == "mixtape.configured-cover-publish-restore-request.v1",
        "publisher_restore_schema"
    );
    let db = configured::configured_database()?;
    // 写入门：恢复同样会写真机曲库。只有已验证家族放行。
    {
        let probe = open(&db, false)?;
        crate::version::require_write_verified(
            &probe,
            &crate::version::installed_app_version(),
        )?;
    }
    ensure!(
        grant.database == db && grant.idle_no_unsaved && grant.lock_ownership_resolved,
        "publisher_restore_trusted_authority"
    );
    let authority = TargetAuthority {
        database: db,
        before_sha: String::new(),
        exact_changes: grant.exact_changes,
        expires_unix_seconds: Some(grant.expires_unix_seconds),
        #[cfg(test)]
        owned_test_root: None,
    };
    rehearsal::restore_target(&q.owned_workdir, &q.operation, &q.output, Some(&authority))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_original_publisher_rejects_before_any_input_or_output() {
        let q = Request {
            schema: "invalid".into(),
            owned_workdir: PathBuf::from("C:/missing"),
            output: PathBuf::from("C:/missing/output"),
            preview: PathBuf::from("C:/missing/input"),
            preview_sha256: "wrong".into(),
        };
        assert_eq!(
            publish(q).unwrap_err().to_string(),
            "configured_original_publication_policy_off"
        );
        assert!(!status()["original_publication_enabled"].as_bool().unwrap());
        assert!(host_authorization().is_err());
        let grant = HostAuthorization {
            database: PathBuf::from("C:/missing/master.db"),
            preview_sha: String::new(),
            exact_changes: vec![],
            idle_no_unsaved: true,
            lock_ownership_resolved: true,
            reopen_available: true,
            expires_unix_seconds: 0,
        };
        assert_eq!(
            register_trusted_host_authorization(grant)
                .unwrap_err()
                .to_string(),
            "configured_original_publication_policy_off"
        );
        let expired = TargetAuthority {
            database: PathBuf::from("C:/missing/master.db"),
            before_sha: String::new(),
            exact_changes: vec![],
            expires_unix_seconds: Some(0),
            owned_test_root: None,
        };
        assert_eq!(
            expired
                .validate(Path::new("C:/missing/master.db"), None, None)
                .unwrap_err()
                .to_string(),
            "publisher_host_authority_expired"
        );
    }
    #[test]
    #[ignore = "opt-in requires pinned author-owned ffmpeg; exclusively new synthetic audio and database outside a declared work root"]
    fn configured_publisher_adapter_full_pipeline_owned_synthetic_only() {
        use std::io::Write;
        let tool = PathBuf::from(
            std::env::var_os("MIXTAPE_PUBLISHER_TEST_FFMPEG")
                .expect("owned pinned ffmpeg required"),
        );
        assert_eq!(
            sha(&tool).unwrap(),
            "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3"
        );
        let root = std::env::temp_dir().join(format!(
            "huaidj-publisher-owned-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let owned = root.join("work");
        let library = root.join("rekordbox");
        let preview = owned.join("preflight");
        fs::create_dir_all(preview.join("current-catalog")).unwrap();
        fs::create_dir_all(library.join("share/old/empty")).unwrap();
        let audio = root.join("自有合成.wav");
        let mut f = fs::File::create(&audio).unwrap();
        let samples = 4410u32;
        f.write_all(b"RIFF").unwrap();
        f.write_all(&(36 + samples * 2).to_le_bytes()).unwrap();
        f.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0").unwrap();
        f.write_all(&44100u32.to_le_bytes()).unwrap();
        f.write_all(&88200u32.to_le_bytes()).unwrap();
        f.write_all(b"\x02\0\x10\0data").unwrap();
        f.write_all(&(samples * 2).to_le_bytes()).unwrap();
        for n in 0..samples {
            let s = ((n as f64 * std::f64::consts::TAU * 330. / 44100.).sin() * 3000.) as i16;
            f.write_all(&s.to_le_bytes()).unwrap();
        }
        drop(f);
        let art = library.join("share/old/source.png");
        let mut raw = vec![];
        for _ in 0..32 {
            raw.push(0);
            raw.extend(vec![170; 32 * 3]);
        }
        let mut encoder = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        encoder.write_all(&raw).unwrap();
        fn chunk(b: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
            b.extend((data.len() as u32).to_be_bytes());
            b.extend(name);
            b.extend(data);
            let mut crc = 0xffffffffu32;
            for byte in name.iter().chain(data) {
                crc ^= *byte as u32;
                for _ in 0..8 {
                    crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb88320 } else { 0 };
                }
            }
            b.extend((!crc).to_be_bytes());
        }
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = vec![];
        ihdr.extend(32u32.to_be_bytes());
        ihdr.extend(32u32.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &encoder.finish().unwrap());
        chunk(&mut png, b"IEND", &[]);
        fs::write(&art, png).unwrap();
        let db = library.join("master.db");
        let c = rusqlite::Connection::open(&db).unwrap();
        c.pragma_update(None, "key", crate::format_key().unwrap())
            .unwrap();
        c.execute_batch("CREATE TABLE djmdContent(ID TEXT PRIMARY KEY,UUID TEXT,FolderPath TEXT,ImagePath TEXT,Rating INTEGER,Commnt TEXT,rb_local_deleted INTEGER);CREATE TABLE djmdCue(ID TEXT,ContentID TEXT,Comment TEXT);INSERT INTO djmdCue VALUES('cue','1','人工 cue')").unwrap();
        for (id, uuid, img) in [("1", "u1", None), ("2", "u2", Some("/old/source.png"))] {
            c.execute(
                "INSERT INTO djmdContent VALUES(?1,?2,?3,?4,5,'人工备注',0)",
                rusqlite::params![id, uuid, audio.to_string_lossy(), img],
            )
            .unwrap();
        }
        let before = crate::fingerprint(&c, &BTreeSet::new()).unwrap();
        let rows = crate::values(&c, "SELECT * FROM djmdContent ORDER BY ID").unwrap();
        drop(c);
        fs::write(library.join("aux.xml"), b"protected-aux").unwrap();
        fs::write(library.join("master.db.huaidj-writer.lock"), b"persistent").unwrap();
        let before_sha = sha(&db).unwrap();
        let manifest = rehearsal::tree(&library).unwrap();
        rehearsal::copy_new(&db, &preview.join("current-catalog/master.db")).unwrap();
        let cat = preview.join("current-catalog/catalog.json");
        save(&cat,&json!({"schema":"mixtape.database-catalog.v1","database_sha256":before_sha,"fingerprint":before,"tables":{"djmdContent":rows}})).unwrap();
        let p = json!({"schema":"mixtape.isolated-cover-pilot-request.v1","owned_workdir":owned,"output":preview.join("not-executed"),"snapshot":preview.join("current-catalog/master.db"),"snapshot_sha256":before_sha,"catalog":cat,"catalog_sha256":sha(&cat).unwrap(),"ffmpeg":tool,"ffmpeg_sha256":sha(&tool).unwrap(),"tracks":[{"id":"1","uuid":"u1","audio":audio,"audio_sha256":sha(&audio).unwrap(),"artwork":art,"artwork_sha256":sha(&art).unwrap(),"reviewed_identity":"独立测试来源图；用途 source_image 已复核","source_record":{"id":"2","uuid":"u2","audio_sha256":sha(&audio).unwrap(),"image_path_before":"/old/source.png","artwork_root":library.join("share"),"artwork_sha256":sha(&art).unwrap()}}]});
        let settings_path = root.join("rekordbox3.settings");
        fs::write(
            &settings_path,
            format!(
                "<VALUE name=\"masterDbDirectory\" val=\"{}\"/>",
                library.to_string_lossy()
            ),
        )
        .unwrap();
        let settings = ReadOnlyFile::open(&settings_path).unwrap();
        save(&preview.join("pilot-plan.json"), &p).unwrap();
        save(&preview.join("library-manifest.json"), &json!(manifest)).unwrap();
        let changes = vec![json!({"id":"1","uuid":"u1","old_ImagePath":null})];
        let mut v = json!({"schema":"mixtape.configured-cover-preview.v1","root":owned,"operation":preview,"configured_database":db,"settings_fact":settings.fact(),"database_sha256":before_sha,"changes":changes,"pilot":preview.join("pilot-plan.json"),"pilot_sha256":sha(&preview.join("pilot-plan.json")).unwrap(),"library_manifest":preview.join("library-manifest.json"),"library_manifest_sha256":sha(&preview.join("library-manifest.json")).unwrap(),"original_library_write":false,"formal_write_enabled":false});
        origin::seal_configured_preview(&owned, &preview, &mut v).unwrap();
        save(&preview.join("configured-preview.json"), &v).unwrap();
        let expected = sha(&preview.join("configured-preview.json")).unwrap();
        let output = owned.join("publish");
        let denied_output = owned.join("denied-publish");
        let denied = Request {
            schema: "mixtape.configured-cover-publish-request.v1".into(),
            owned_workdir: owned.clone(),
            output: denied_output.clone(),
            preview: preview.clone(),
            preview_sha256: expected.clone(),
        };
        let denied_grant = HostAuthorization {
            database: db.clone(),
            preview_sha: expected.clone(),
            exact_changes: changes.clone(),
            idle_no_unsaved: false,
            lock_ownership_resolved: true,
            reopen_available: true,
            expires_unix_seconds: now().unwrap() + 600,
        };
        assert_eq!(
            execute_target(
                denied,
                denied_grant,
                ReadOnlyFile::open(&settings_path).unwrap(),
                db.clone()
            )
            .unwrap_err()
            .to_string(),
            "publisher_trusted_lifecycle_or_target_missing"
        );
        assert!(!denied_output.exists());
        let grant = HostAuthorization {
            database: db.clone(),
            preview_sha: expected.clone(),
            exact_changes: changes.clone(),
            idle_no_unsaved: true,
            lock_ownership_resolved: true,
            reopen_available: true,
            expires_unix_seconds: now().unwrap() + 600,
        };
        let q = Request {
            schema: "mixtape.configured-cover-publish-request.v1".into(),
            owned_workdir: owned.clone(),
            output: output.clone(),
            preview,
            preview_sha256: expected,
        };
        let result = execute_target(q, grant, settings, db.clone()).unwrap();
        assert_eq!(result["status"], "published_reopen_UI_pending");
        let installed = &result["transaction"];
        assert_eq!(installed["changes"].as_array().unwrap().len(), 1);
        let authority = TargetAuthority {
            database: db.clone(),
            before_sha: before_sha.clone(),
            exact_changes: changes,
            expires_unix_seconds: Some(now().unwrap() + 600),
            owned_test_root: None,
        };
        let committed = sha(&db).unwrap();
        fs::write(library.join("aux.xml"), b"new-manual-aux").unwrap();
        assert_eq!(
            rehearsal::restore_target(
                &owned,
                &output,
                &owned.join("restore-denied"),
                Some(&authority)
            )
            .unwrap_err()
            .to_string(),
            "restore_current_library_CAS"
        );
        assert_eq!(sha(&db).unwrap(), committed);
        assert_eq!(
            fs::read(library.join("aux.xml")).unwrap(),
            b"new-manual-aux"
        );
        fs::write(library.join("aux.xml"), b"protected-aux").unwrap();
        rehearsal::restore_target(&owned, &output, &owned.join("restore"), Some(&authority))
            .unwrap();
        assert_eq!(sha(&db).unwrap(), before_sha);
        assert_eq!(rehearsal::tree(&library).unwrap(), manifest);
        save(&owned.join("synthetic-publisher-readback.json"),&json!({"schema":"mixtape.owned-synthetic-publisher-test.v1","synthetic_only":true,"fixture":root,"publisher_adapter":"PASS","missing_idle_rejected_before_output":true,"changed_aux_restore_rejected_and_preserved":true,"complete_restore":true,"original_user_library_write":false,"native_UI":"NOT_RUN","transaction":installed})).unwrap();
        println!("synthetic_only_complete_publish_restore={}", root.display());
    }
}
