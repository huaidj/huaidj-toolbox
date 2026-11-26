//! Closed owned-library rehearsal. This is never an original-library write gate.
use crate::{bound, fingerprint, no_journal, open, save_owned, sha, Pilot};
use anyhow::{anyhow, bail, ensure, Context, Result};
use huaidj_audio_prepare::{declared_owned_dirs, validate_owned_output, ReadOnlyFile};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
};

/// The rehearsal/import single writer lock. The file itself states who owns it
/// (pid, process start time, host, role, creation time); a stale lock is taken
/// over with evidence instead of refusing every later writer forever (B1-02).
pub(super) fn cover_writer_lock(
    library: &Path,
    role: &str,
    evidence: &crate::writer_lock::Evidence<'_>,
) -> Result<crate::writer_lock::WriterLock> {
    crate::writer_lock::acquire(
        &library.join("huaidj-cover-writer.lock"),
        role,
        Some(*evidence),
    )
}
fn owned(root: &Path, p: &Path) -> Result<()> {
    validate_owned_output(root, p).map_err(|e| anyhow!(e))?;
    huaidj_identity_cover::source_index::no_links(p).map_err(|e| anyhow!(e))?;
    Ok(())
}
/// Locks this project itself has written, across the Mixtape -> HuaiDJ rename.
/// Historical files with these names are judged by their own identity; anything
/// else that looks like a writer lock is still reported, never bypassed.
fn own_writer_lock_name(name:&str)->bool {
    let n=name.to_lowercase();
    ["huaidj","mixtape"].iter().any(|brand| {
        n==format!("{brand}-cover-writer.lock")
            || n==format!("{brand}-artwork-writer.lock")
            || n==format!("master.db.{brand}-writer.lock")
    })
}
/// Compatible historical writer files stay present and byte-identical; never
/// delete or bypass. They are now also judged: an exclusive handle still means a
/// live writer (`compatible_library_writer_busy`), a live or foreign owner
/// record refuses, and a stale one is allowed with an evidence event. A stale
/// file no longer blocks the library forever just because nobody can name its
/// owner (B1-02/B1-03).
fn compatible_locks(library:&Path, original:bool, evidence:Option<crate::writer_lock::Evidence<'_>>)->Result<Vec<File>> {
    use crate::writer_lock as locks;
    let mut files=vec![];
    if original {
        let mut own=vec![];
        for e in fs::read_dir(library)? {
            let name=e?.file_name().to_string_lossy().to_lowercase();
            if !(name.ends_with(".lock") && (name.contains("writer")||name.contains("mixtape"))) {continue;}
            ensure!(own_writer_lock_name(&name),"publisher_unknown_writer_lock");
            // The cover lock is this process' own live lock (self-identifying,
            // with its own stale takeover); the legacy scan never opens it.
            if name.ends_with("-cover-writer.lock") {continue;}
            own.push(library.join(name));
        }
        for path in own {
            let f=OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(&path).context("compatible_library_writer_busy")?;
            huaidj_audio_prepare::validate_ordinary_read_handle(&f).map_err(|e|anyhow!(e))?;
            let raw=fs::read(&path).context("compatible_library_writer_busy")?;
            let verdict=locks::classify(&raw,&locks::host_name());
            if verdict.refuses() {
                let code=match &verdict {
                    locks::Verdict::OwnerAlive{..}=>locks::REFUSED_OWNER_ALIVE,
                    locks::Verdict::ForeignHost{..}=>locks::REFUSED_FOREIGN_HOST,
                    locks::Verdict::Unverifiable{..}=>locks::REFUSED_UNVERIFIABLE,
                    _=>"compatible_library_writer_busy",
                };
                bail!("{code}:{}:{}",path.display(),verdict.message());
            }
            if let Some(ev)=evidence {
                let event=locks::compatible_lock_event(&path,&raw,&verdict,"compatible_lock_stale_allowed")?;
                locks::append_evidence(ev.root,ev.file,event)?;
            }
            files.push(f);
        }
    }
    Ok(files)
}
// Keep the same ancestor/no-reparse policy, but hold each directory once for a bulk pass.
#[derive(Default)]
struct TreeLease {
    dirs: BTreeMap<PathBuf, File>,
}
impl TreeLease {
    fn directory(&mut self, path: &Path, create: bool) -> Result<()> {
        for d in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if self.dirs.contains_key(d) {
                continue;
            }
            if create && !d.exists() {
                fs::create_dir(d)?;
            }
            let file = OpenOptions::new()
                .access_mode(0)
                .share_mode(1)
                .custom_flags(0x02200000)
                .open(d)?;
            let m = file.metadata()?;
            ensure!(
                m.is_dir() && m.file_attributes() & 0x400 == 0,
                "bulk_reparse_directory_rejected"
            );
            self.dirs.insert(d.to_path_buf(), file);
        }
        Ok(())
    }
    fn file(&mut self, path: &Path) -> Result<File> {
        self.directory(path.parent().context("bulk_parent")?, false)?;
        let f = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(0x00200000)
            .open(path)?;
        huaidj_audio_prepare::validate_ordinary_read_handle(&f).map_err(|e| anyhow!(e))?;
        Ok(f)
    }
    fn hash(&mut self, path: &Path) -> Result<String> {
        let mut f = self.file(path)?;
        let result = stream_hash(&mut f)?;
        huaidj_audio_prepare::validate_ordinary_read_handle(&f).map_err(|e| anyhow!(e))?;
        Ok(result)
    }
}
fn stream_hash(file: &mut File) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}
pub(super) fn tree(root: &Path) -> Result<Vec<Value>> {
    let mut lease = TreeLease::default();
    lease.directory(root, false)?;
    let mut pending = vec![root.to_path_buf()];
    let mut files = vec![];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let p = entry?.path();
            let metadata = fs::symlink_metadata(&p)?;
            ensure!(
                metadata.file_attributes() & 0x400 == 0,
                "bulk_reparse_entry_rejected"
            );
            if metadata.is_dir() {
                lease.directory(&p, false)?;
                files.push(json!({"relative":p.strip_prefix(root)?,"kind":"directory"}));
                pending.push(p);
            } else {
                ensure!(metadata.is_file(), "unsupported_library_entry");
                let rel = p.strip_prefix(root)?;
                if rel == Path::new("master.db") || rel == Path::new("huaidj-cover-writer.lock") {
                    continue;
                }
                files.push(json!({"relative":rel,"sha256":lease.hash(&p)?}));
            }
            ensure!(
                pending.len() + files.len() <= 100000,
                "owned_auxiliary_limit"
            );
        }
    }
    files.sort_by_key(|v| v["relative"].as_str().unwrap_or("").to_owned());
    Ok(files)
}
pub(super) fn relative(value: &Value) -> Result<PathBuf> {
    let p = PathBuf::from(value.as_str().context("relative_path")?.replace('/', "\\"));
    ensure!(
        !p.as_os_str().is_empty()
            && !p.to_string_lossy().contains(':')
            && p.components().all(|c| matches!(c, Component::Normal(_))),
        "unsafe_relative_asset_path"
    );
    Ok(p)
}
pub(super) fn copy_new(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to.parent().context("copy_parent")?)?;
    ReadOnlyFile::open(from)
        .map_err(|e| anyhow!(e))?
        .intake_copy(to)
        .map_err(|e| anyhow!(e))?;
    Ok(())
}
pub(super) fn copy_tree(source: &Path, target: &Path, manifest: &[Value]) -> Result<()> {
    copy_tree_checked(source,target,manifest,||Ok(()))
}
pub(super) fn copy_tree_checked(source: &Path, target: &Path, manifest: &[Value], mut checkpoint:impl FnMut()->Result<()>) -> Result<()> {
    ensure!(
        !target.starts_with(source) && !source.starts_with(target) && manifest.len() <= 100000,
        "bulk_copy_overlap_or_limit"
    );
    let mut lease = TreeLease::default();
    lease.directory(source, false)?;
    lease.directory(target, false)?;
    for entry in manifest {
        checkpoint()?;
        let rel = relative(&entry["relative"])?;
        if entry["kind"] == "directory" {
            lease.directory(&source.join(&rel), false)?;
            lease.directory(&target.join(rel), true)?;
            continue;
        }
        let mut input = lease.file(&source.join(&rel))?;
        ensure!(
            input.metadata()?.len() <= 2 * 1024 * 1024 * 1024,
            "intake_limit_2GiB"
        );
        let path = target.join(rel);
        lease.directory(path.parent().context("bulk_output_parent")?, true)?;
        let mut output = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(1)
            .custom_flags(0x00200000)
            .open(&path)?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 65536];
        loop {
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            output.write_all(&buffer[..n])?;
        }
        let expected = entry["sha256"].as_str().context("bulk_expected_sha")?;
        ensure!(
            format!("{:x}", hash.finalize()) == expected,
            "bulk_source_CAS"
        );
        output.sync_all()?;
        output.seek(SeekFrom::Start(0))?;
        ensure!(
            stream_hash(&mut output)? == expected,
            "bulk_destination_readback"
        );
        huaidj_audio_prepare::validate_ordinary_read_handle(&input).map_err(|e| anyhow!(e))?;
        huaidj_audio_prepare::validate_ordinary_read_handle(&output).map_err(|e| anyhow!(e))?;
    }
    Ok(())
}
pub(super) fn backup_library(db: &Path, out: &Path, aux: &[Value], before: &Value) -> Result<PathBuf> {
    let library = db.parent().context("library_parent")?;
    let backup = out.join("backup");
    fs::create_dir(&backup)?;
    copy_new(db, &backup.join("master.db"))?;
    copy_tree(library, &backup, aux)?;
    let restored = out.join("restore-validation");
    fs::create_dir(&restored)?;
    copy_new(&backup.join("master.db"), &restored.join("master.db"))?;
    copy_tree(&backup, &restored, aux)?;
    ensure!(
        fingerprint(&open(&restored.join("master.db"), false)?, &BTreeSet::new())? == *before
            && tree(&restored)? == aux,
        "whole_library_restore_validation"
    );
    Ok(backup)
}
fn clear_added(library: &Path, added: &[Value]) -> Result<()> {
    let mut dirs = BTreeSet::new();
    for f in added {
        let rel = relative(&f["relative"])?;
        let p = library.join(rel);
        huaidj_identity_cover::source_index::no_links(&p).map_err(|e| anyhow!(e))?;
        ensure!(
            p.starts_with(library.join("share")),
            "asset_cleanup_outside_share"
        );
        if p.exists() {
            ensure!(sha(&p)? == f["sha256"], "changed_asset_preserved");
            fs::remove_file(&p)?;
        }
        let mut parent = p.parent();
        while let Some(d) = parent {
            if d == library || d == library.join("share") {
                break;
            }
            dirs.insert(d.to_path_buf());
            parent = d.parent();
        }
    }
    let mut dirs = dirs.into_iter().collect::<Vec<_>>();
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for d in dirs {
        if d.exists() {
            fs::remove_dir(&d).context("unexpected_asset_directory_contents_preserved")?;
        }
    }
    Ok(())
}
fn clear_added_with_aux(library: &Path, added: &[Value], aux: &[Value]) -> Result<()> {
    clear_added(library, added)?;
    if !aux
        .iter()
        .any(|v| v["kind"] == "directory" && v["relative"] == json!(Path::new("share")))
        && library.join("share").exists()
    {
        fs::remove_dir(library.join("share")).context("unexpected_share_contents_preserved")?;
    }
    Ok(())
}
pub(super) fn restore_db(
    db: &Path,
    backup: &Path,
    expected_current: &str,
    expected_before: &str,
) -> Result<()> {
    no_journal(db)?;
    ensure!(sha(db)? == expected_current, "restore_current_database_CAS");
    // Only an owned, closed clone. Original databases are never accepted by this route.
    // The backup handle stays open for the whole staging copy, so the source
    // cannot be substituted between the CAS check and the copy.
    let source = backup.join("master.db");
    let pin = ReadOnlyFile::open(&source).map_err(|e| anyhow!(e))?;
    ensure!(
        pin.fact()["sha256"] == expected_before,
        "restore_backup_CAS"
    );
    // Stage a verified sibling copy, then replace the live database with ONE
    // directory move. `fs::copy` wrote into the live file, so a crash, a full
    // disk or a killed process could leave a half written `master.db` that is
    // neither the current nor the restored version (B2 H-1/M-1).
    let staged = crate::document::staged_path(db, "restore")?;
    let copy = pin.intake_copy(&staged).map_err(|e| anyhow!(e));
    let staged_ok = copy.and_then(|()| pin.check().map_err(|e| anyhow!(e)));
    if let Err(e) = staged_ok {
        let _ = fs::remove_file(&staged);
        return Err(e);
    }
    if let Err(e) = crate::document::publish_replace(&staged, db) {
        let _ = fs::remove_file(&staged);
        return Err(e);
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(db)?
        .sync_all()?;
    ensure!(sha(db)? == expected_before, "database_restore_readback");
    Ok(())
}
pub(super) fn install(
    root: &Path,
    db: &Path,
    out: &Path,
    expected: &str,
    staged: &Value,
    after_commit: impl FnOnce() -> Result<()>,
) -> Result<Value> {
    install_target(root, db, out, expected, staged, None, after_commit)
}
pub(super) fn install_target(
    root: &Path, db: &Path, out: &Path, expected: &str, staged: &Value,
    authority: Option<&crate::publisher::TargetAuthority>,
    after_commit: impl FnOnce() -> Result<()>,
) -> Result<Value> {
    if let Some(a) = authority { a.validate(db, Some(expected), Some(staged))?; }
    else { owned(root, db)?; }
    owned(root, out)?;
    let library = db.parent().context("library_parent")?;
    ensure!(
        db.file_name().is_some_and(|n| n == "master.db")
            && !out.starts_with(library)
            && !library.starts_with(out),
        "owned_library_output_overlap"
    );
    let _dirs = declared_owned_dirs(if authority.is_some() {library} else {root}, library).map_err(|e| anyhow!(e))?;
    let _output = declared_owned_dirs(root, out).map_err(|e| anyhow!(e))?;
    // Takeover decisions are recorded inside the operation directory, never in
    // the library itself.
    let evidence_file=out.join("writer-lock-evidence.json");
    let evidence=crate::writer_lock::Evidence{root,file:&evidence_file};
    // Compatible historical writer files stay present and byte-identical; never delete or bypass.
    let _legacy_locks=compatible_locks(library,authority.is_some(),Some(evidence))?;
    let _lock = cover_writer_lock(library,"owned-cover-rehearsal-install",&evidence)?;
    let lock_takeover=_lock.takeover().cloned();
    no_journal(db)?;
    ensure!(sha(db)? == expected, "owned_library_snapshot_CAS");
    let updates = staged["updates"].as_array().context("staged_updates")?;
    ensure!(
        !updates.is_empty() && updates.len() <= 3,
        "rehearsal_first_1_to_3_only"
    );
    let c = open(db, false)?;
    let before = fingerprint(&c, &BTreeSet::new())?;
    ensure!(
        before == staged["whole_database_before"],
        "staged_library_logical_CAS"
    );
    let mut ids = BTreeSet::new();
    let mut changes = vec![];
    let mut added = vec![];
    let mut sources = vec![];
    for u in updates {
        let id = u["id"].as_str().context("target_id")?;
        let uuid = u["uuid"].as_str().context("target_uuid")?;
        ensure!(
            ids.insert(id.to_owned()) && id.bytes().all(|b| b.is_ascii_digit()),
            "duplicate_or_unsafe_target"
        );
        let row: (String, Option<String>, i64) = c.query_row(
            "SELECT UUID,ImagePath,rb_local_deleted FROM djmdContent WHERE ID=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        ensure!(row.0 == uuid && row.2 == 0, "exact_target_identity_CAS");
        let image = u["new_ImagePath"].as_str().context("new_image_path")?;
        let image_rel = relative(&json!(image.trim_start_matches('/')))?;
        let prefix = image_rel
            .components()
            .next()
            .context("asset_prefix")?
            .as_os_str()
            .to_string_lossy()
            .into_owned();
        ensure!(
            prefix.starts_with("huaidj-") && !library.join("share").join(&prefix).exists(),
            "new_artwork_namespace_collision"
        );
        changes.push(json!({"id":id,"uuid":uuid,"old_ImagePath":row.1,"new_ImagePath":image}));
        for a in u["assets"].as_array().context("staged_assets")? {
            let source = PathBuf::from(a["path"].as_str().context("staged_asset_path")?);
            owned(root, &source)?;
            ensure!(source.starts_with(out), "staged_asset_outside_operation");
            let name = source.file_name().context("staged_asset_name")?;
            // The shared pilot emits these three known derived image names.
            ensure!(
                matches!(
                    name.to_str(),
                    Some("artwork.jpg" | "artwork_m.jpg" | "artwork_s.jpg")
                ),
                "unexpected_staged_asset_name"
            );
            let destination = library
                .join("share")
                .join(image_rel.parent().context("image_parent")?)
                .join(name);
            if authority.is_some() {
                ensure!(destination.starts_with(library.join("share")), "publisher_asset_scope");
                huaidj_identity_cover::source_index::no_links(&destination).map_err(|e|anyhow!(e))?;
            } else { owned(root, &destination)?; }
            ensure!(
                !destination.exists(),
                "existing_artwork_would_be_overwritten"
            );
            let pin = ReadOnlyFile::open(&source).map_err(|e| anyhow!(e))?;
            ensure!(pin.fact()["sha256"] == a["sha256"], "staged_asset_CAS");
            added.push(json!({"relative":destination.strip_prefix(library)?,"sha256":a["sha256"]}));
            sources.push((pin, destination));
        }
    }
    let protected = fingerprint(&c, &ids)?;
    drop(c);
    let aux = tree(library)?;
    let backup = backup_library(db, out, &aux, &before)?;
    let mut prepared = json!({"schema":"mixtape.owned-cover-rehearsal-prepared.v1","root":root,"operation":out,"library":library,"database":db,"before_sha256":expected,"whole_database_before":before,"auxiliary":aux,"backup":backup,"changes":changes,"added_assets":added,"original_library_write":false});
    prepared["original_library_write"] = json!(authority.is_some());
    if authority.is_some() { prepared["schema"]=json!("mixtape.configured-transaction-prepared.v1"); }
    if let Some(takeover)=lock_takeover { prepared["stale_writer_lock_takeover"]=takeover; prepared["writer_lock_evidence"]=json!(evidence_file); }
    huaidj_identity_cover::public_source::origin::seal_library_transaction(root, out, &mut prepared)
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    save_owned(root,&out.join("rehearsal-prepared.json"), &prepared)?;
    let mut committed_sha = None;
    let attempt = (|| -> Result<Value> {
        no_journal(db)?;
        ensure!(
            sha(db)? == expected && tree(library)? == aux,
            "fresh_library_CAS"
        );
        for (pin, destination) in &sources {
            fs::create_dir_all(destination.parent().context("asset_parent")?)?;
            pin.intake_copy(destination).map_err(|e| anyhow!(e))?;
        }
        if let Some(a)=authority { a.validate(db,Some(expected),Some(staged))?; }
        let _fresh_compatible_locks=compatible_locks(library,authority.is_some(),Some(evidence))?;
        let mut c = open(db, true)?;
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)?;
        ensure!(
            fingerprint(&tx, &BTreeSet::new())? == before,
            "transaction_library_CAS"
        );
        for ch in &changes {
            let old = ch["old_ImagePath"].as_str();
            ensure!(tx.execute("UPDATE djmdContent SET ImagePath=?1 WHERE ID=?2 AND UUID=?3 AND ImagePath IS ?4 AND rb_local_deleted=0",rusqlite::params![ch["new_ImagePath"].as_str(),ch["id"].as_str(),ch["uuid"].as_str(),old])?==1,"transaction_exact_row_CAS");
        }
        ensure!(
            fingerprint(&tx, &ids)? == protected,
            "transaction_protected_fields_changed"
        );
        for (pin, _) in &sources {
            pin.check().map_err(|e| anyhow!(e))?;
        }
        tx.commit()?;
        drop(c);
        let current = sha(db)?;
        committed_sha = Some(current.clone());
        after_commit()?;
        let reopened = open(db, false)?;
        ensure!(
            fingerprint(&reopened, &ids)? == protected,
            "independent_protected_readback"
        );
        for ch in &changes {
            let actual: String = reopened.query_row(
                "SELECT ImagePath FROM djmdContent WHERE ID=?1 AND UUID=?2",
                rusqlite::params![ch["id"].as_str(), ch["uuid"].as_str()],
                |r| r.get(0),
            )?;
            ensure!(
                json!(actual) == ch["new_ImagePath"],
                "independent_ImagePath_readback"
            );
        }
        drop(reopened);
        let mut expected_tree = aux.clone();
        expected_tree.extend(added.clone());
        for f in &added {
            let rel = relative(&f["relative"])?;
            let mut parent = rel.parent();
            while let Some(d) = parent.filter(|d| !d.as_os_str().is_empty()) {
                let entry = json!({"relative":d,"kind":"directory"});
                if !expected_tree.contains(&entry) {
                    expected_tree.push(entry);
                }
                parent = d.parent();
            }
        }
        expected_tree.sort_by_key(|v| v["relative"].as_str().unwrap_or("").to_owned());
        ensure!(
            tree(library)? == expected_tree,
            "independent_auxiliary_readback"
        );
        let mut result = json!({"schema":"mixtape.owned-cover-rehearsal-result.v1","root":root,"operation":out,"status":"completed_owned_rehearsal","prepared":out.join("rehearsal-prepared.json"),"prepared_sha256":sha(&out.join("rehearsal-prepared.json"))?,"database":db,"database_after_sha256":current,"whole_database_after":fingerprint(&open(db,false)?,&BTreeSet::new())?,"library_after":expected_tree,"changes":changes,"staged_source_protection":staged["updates"],"fresh_backup_restore_validated":true,"production_write":false,"original_library_write":false,"rb_UI_accepted":false});
        result["original_library_write"]=json!(authority.is_some());
        result["production_write"]=json!(authority.is_some());
        result["production_accepted"]=json!(false);
        if authority.is_some() { result["schema"]=json!("mixtape.configured-transaction-result.v1"); result["status"]=json!("completed_configured_transaction_UI_pending"); }
        huaidj_identity_cover::public_source::origin::seal_library_transaction(root, out, &mut result)
            .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
        save_owned(root,&out.join("rehearsal-result.json"), &result)?;
        Ok(result)
    })();
    if let Err(e) = attempt {
        let rollback = (|| -> Result<()> {
            if let Some(current) = committed_sha {
                restore_db(db, &backup, &current, expected)?;
            } else {
                ensure!(
                    fingerprint(&open(db, false)?, &BTreeSet::new())? == before,
                    "transaction_rollback_logical_CAS"
                );
                let current = sha(db)?;
                if current != expected {
                    restore_db(db, &backup, &current, expected)?;
                }
            }
            clear_added_with_aux(library, &added, &aux)?;
            ensure!(
                tree(library)? == aux
                    && fingerprint(&open(db, false)?, &BTreeSet::new())? == before,
                "rollback_whole_library_readback"
            );
            Ok(())
        })();
        let message = e.to_string();
        save_owned(
            root,
            &out.join("rehearsal-failure.json"),
            &json!({"status":"failed_library_transaction","error":message,"rollback_verified":rollback.is_ok(),"rollback_error":rollback.err().map(|e|e.to_string()),"original_library_write":authority.is_some(),"production_write":authority.is_some(),"production_accepted":false}),
        )?;
        return Err(anyhow!(message));
    }
    attempt
}
pub(super) fn restore(root: &Path, operation: &Path, report: &Path) -> Result<Value> {
    restore_target(root, operation, report, None)
}
pub(super) fn restore_target(root: &Path, operation: &Path, report: &Path, authority: Option<&crate::publisher::TargetAuthority>) -> Result<Value> {
    owned(root, operation)?;
    owned(root, report)?;
    ensure!(
        !report.starts_with(operation),
        "restore_report_inside_operation"
    );
    let _operation = declared_owned_dirs(root, operation).map_err(|e| anyhow!(e))?;
    let _report_parent = declared_owned_dirs(root, report.parent().context("report_parent")?)
        .map_err(|e| anyhow!(e))?;
    let result_path = operation.join("rehearsal-result.json");
    let result_pin = ReadOnlyFile::open(&result_path).map_err(|e| anyhow!(e))?;
    let result: Value = serde_json::from_slice(
        &result_pin
            .raw_limit(32 * 1024 * 1024)
            .map_err(|e| anyhow!(e))?,
    )?;
    huaidj_identity_cover::public_source::origin::verify_library_transaction(root, operation, &result, authority.is_some())
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    let (prepared_pin, p) = bound(
        &operation.join("rehearsal-prepared.json"),
        result["prepared_sha256"].as_str().context("prepared_sha")?,
    )?;
    huaidj_identity_cover::public_source::origin::verify_library_transaction(root, operation, &p, authority.is_some())
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    ensure!(p["root"] == json!(root), "restore_root_binding");
    let db = PathBuf::from(p["database"].as_str().context("restore_database")?);
    if let Some(a)=authority { a.validate_restore(&db,&p["changes"])?; } else { owned(root, &db)?; }
    let library = db.parent().context("restore_parent")?;
    ensure!(
        p["library"] == json!(library)
            && db.file_name().is_some_and(|n| n == "master.db")
            && !report.starts_with(library),
        "restore_layout"
    );
    let _dirs = declared_owned_dirs(if authority.is_some() {library} else {root}, library).map_err(|e| anyhow!(e))?;
    let evidence_file=operation.join("writer-lock-evidence.json");
    let evidence=crate::writer_lock::Evidence{root,file:&evidence_file};
    let _legacy_locks=compatible_locks(library,authority.is_some(),Some(evidence))?;
    let _lock = cover_writer_lock(library,"owned-cover-rehearsal-restore",&evidence)?;
    let lock_takeover=_lock.takeover().cloned();
    no_journal(&db)?;
    ensure!(
        sha(&db)? == result["database_after_sha256"]
            && json!(tree(library)?) == result["library_after"],
        "restore_current_library_CAS"
    );
    let backup = PathBuf::from(p["backup"].as_str().context("backup")?);
    owned(root, &backup)?;
    ensure!(
        backup == operation.join("backup"),
        "backup_operation_binding"
    );
    ensure!(
        json!(tree(&backup)?) == p["auxiliary"],
        "backup_auxiliary_CAS"
    );
    prepared_pin.check().map_err(|e| anyhow!(e))?;
    result_pin.check().map_err(|e| anyhow!(e))?;
    // Validation of the full backup, before replacing even the owned clone.
    ensure!(
        fingerprint(&open(&backup.join("master.db"), false)?, &BTreeSet::new())?
            == p["whole_database_before"],
        "restore_backup_logical_CAS"
    );
    fs::create_dir(report)?;
    let _fresh_compatible_locks=compatible_locks(library,authority.is_some(),Some(evidence))?;
    restore_db(
        &db,
        &backup,
        result["database_after_sha256"]
            .as_str()
            .context("after_sha")?,
        p["before_sha256"].as_str().context("before_sha")?,
    )?;
    clear_added_with_aux(
        library,
        p["added_assets"].as_array().context("added_assets")?,
        p["auxiliary"].as_array().context("auxiliary")?,
    )?;
    ensure!(
        json!(tree(library)?) == p["auxiliary"]
            && fingerprint(&open(&db, false)?, &BTreeSet::new())? == p["whole_database_before"],
        "restore_whole_library_readback"
    );
    if let Some(a)=authority { a.validate(&db,None,None)?; }
    let mut v = json!({"schema":if authority.is_some(){"mixtape.configured-transaction-restore.v1"}else{"mixtape.owned-cover-rehearsal-restore.v1"},"status":if authority.is_some(){"restored_configured_transaction"}else{"restored_owned_rehearsal"},"database":db,"database_sha256":sha(&db)?,"whole_library_restored":true,"production_write":authority.is_some(),"production_accepted":false,"original_library_write":authority.is_some()});
    if let Some(takeover)=lock_takeover { v["stale_writer_lock_takeover"]=takeover; v["writer_lock_evidence"]=json!(evidence_file); }
    save_owned(root,&report.join("restore-result.json"), &v)?;
    Ok(v)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    schema: String,
    owned_workdir: PathBuf,
    output: PathBuf,
    library: PathBuf,
    snapshot_sha256: String,
    pilot: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RestoreRequest {
    schema: String,
    owned_workdir: PathBuf,
    operation: PathBuf,
    output: PathBuf,
}
pub(super) fn restore_request(q: RestoreRequest) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.owned-cover-rehearsal-restore-request.v1",
        "rehearsal_restore_schema"
    );
    restore(&q.owned_workdir, &q.operation, &q.output)
}
pub(super) fn run(q: Request) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.owned-cover-rehearsal-request.v1",
        "rehearsal_schema"
    );
    owned(&q.owned_workdir, &q.library)?;
    owned(&q.owned_workdir, &q.output)?;
    ensure!(
        q.library
            .file_name()
            .is_some_and(|n| n == "rehearsal-library"),
        "explicit_rehearsal_clone_only"
    );
    ensure!(
        !q.output.exists()
            && !q.output.starts_with(&q.library)
            && !q.library.starts_with(&q.output),
        "rehearsal_output_layout"
    );
    let db = q.library.join("master.db");
    no_journal(&db)?;
    ensure!(sha(&db)? == q.snapshot_sha256, "rehearsal_initial_CAS");
    // 写入门：rehearsal 会向一份 rekordbox 格式的曲库副本写入。只有已验证
    // 家族（rekordbox 6）放行；未验证版本在创建输出前明确拒绝。
    {
        let probe = crate::open(&db, false)?;
        crate::version::require_write_verified(
            &probe,
            &crate::version::installed_app_version(),
        )?;
    }
    fs::create_dir(&q.output)?;
    let snapshot = q.output.join("input-master.db");
    copy_new(&db, &snapshot)?;
    let mut p: Pilot = serde_json::from_value(q.pilot)?;
    ensure!(
        p.owned_workdir == q.owned_workdir && p.snapshot_sha256 == q.snapshot_sha256,
        "rehearsal_pilot_binding"
    );
    // Public origin seals bind their exact snapshot/output. Never rewrite that signed envelope.
    ensure!(
        p.schema == "mixtape.isolated-cover-pilot-request.v1"
            && p.public_source_context.is_none()
            && p.public_origin_authorization.is_none()
            && p.source_catalog.is_none()
            && p.tracks
                .iter()
                .all(|t| t.source_context.is_none() && t.source_record.is_some()),
        "rehearsal_database_source_only"
    );
    p.snapshot = snapshot;
    p.output = q.output.join("staged-library");
    let ffmpeg = p.ffmpeg.clone();
    let tool = ReadOnlyFile::open(&ffmpeg).map_err(|e| anyhow!(e))?;
    let staged = crate::pilot(p)?;
    let mut audio_pins = vec![];
    for u in staged["updates"].as_array().context("staged_updates")? {
        let path = PathBuf::from(u["audio"].as_str().context("audio_path")?);
        let pin = ReadOnlyFile::open(&path).map_err(|e| anyhow!(e))?;
        ensure!(
            pin.fact()["sha256"] == u["source_sha256"],
            "post_stage_audio_CAS"
        );
        audio_pins.push((path, pin, u["pcm_before_sha256"].clone()));
    }
    install(
        &q.owned_workdir,
        &db,
        &q.output,
        &q.snapshot_sha256,
        &staged,
        || {
            tool.check().map_err(|e| anyhow!(e))?;
            for (path, pin, pcm) in &audio_pins {
                pin.check().map_err(|e| anyhow!(e))?;
                ensure!(
                    json!(huaidj_conversion_core::native::decoded_pcm_hash(
                        &ffmpeg, path
                    )?) == *pcm,
                    "owned_commit_PCM_readback"
                );
                pin.check().map_err(|e| anyhow!(e))?;
            }
            Ok(())
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fingerprint, open, save, sha};
    use serde_json::json;
    use std::{collections::BTreeSet, fs, path::PathBuf};
    fn fixture() -> (PathBuf, PathBuf, PathBuf, serde_json::Value) {
        fixture_named("rehearsal-library")
    }
    fn fixture_named(name: &str) -> (PathBuf, PathBuf, PathBuf, serde_json::Value) {
        let root = std::env::temp_dir().join(format!(
            "huaidj-inplace-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let library = root.join(name);
        fs::create_dir(&library).unwrap();
        let db = library.join("master.db");
        let c = open_new(&db);
        c.execute_batch("CREATE TABLE djmdContent(ID TEXT PRIMARY KEY,UUID TEXT,FolderPath TEXT,ImagePath TEXT,Rating INTEGER,Commnt TEXT,rb_local_deleted INTEGER);CREATE TABLE djmdCue(ID TEXT,ContentID TEXT,Comment TEXT);INSERT INTO djmdContent VALUES('1','u1','owned.wav',NULL,5,'人工备注',0),('2','u2','second.wav','old/artwork.jpg',4,'保留',0);INSERT INTO djmdCue VALUES('cue','1','cue备注')").unwrap();
        drop(c);
        fs::create_dir(library.join("old")).unwrap();
        fs::write(library.join("old/artwork.jpg"), b"existing-image").unwrap();
        fs::write(library.join("master.backup.db"), b"auxiliary").unwrap();
        let out = root.join("operation");
        fs::create_dir(&out).unwrap();
        let image = out.join("artwork.jpg");
        fs::write(&image, b"rendered-image").unwrap();
        let before = fingerprint(&open(&db, false).unwrap(), &BTreeSet::new()).unwrap();
        let staged = json!({"whole_database_before":before,"updates":[{"id":"1","uuid":"u1","new_ImagePath":"/huaidj-test/1/artwork.jpg","assets":[{"path":image,"sha256":sha(&image).unwrap()}]}]});
        (root, db, out, staged)
    }
    fn open_new(p: &std::path::Path) -> rusqlite::Connection {
        let c = rusqlite::Connection::open(p).unwrap();
        c.pragma_update(None, "key", crate::format_key().unwrap())
            .unwrap();
        c
    }
    #[test]
    fn whole_manifest_restores_empty_directories_and_real_library_size() {
        let (root, db, out, staged) = fixture();
        let library = db.parent().unwrap();
        fs::create_dir_all(library.join("PIONEER/empty/nested")).unwrap();
        let manifest = tree(library).unwrap();
        assert!(manifest.iter().any(|v| v["relative"]
            .as_str()
            .is_some_and(|s| Path::new(s) == Path::new("PIONEER/empty/nested"))
            && v["kind"] == "directory"));
        let old = sha(&db).unwrap();
        install(&root, &db, &out, &old, &staged, || Ok(())).unwrap();
        assert!(out.join("backup/PIONEER/empty/nested").is_dir());
        restore(&root, &out, &root.join("restore-report")).unwrap();
        assert_eq!(tree(library).unwrap(), manifest);
    }
    #[test]
    fn configured_basename_uses_shared_transaction_without_renaming_original() {
        let (root, db, out, staged) = fixture_named("rekordbox");
        let old = sha(&db).unwrap();
        install(&root, &db, &out, &old, &staged, || Ok(())).unwrap();
        restore(&root, &out, &root.join("restore-report")).unwrap();
        assert_eq!(sha(&db).unwrap(), old);
        let q = Request {
            schema: "mixtape.owned-cover-rehearsal-request.v1".into(),
            owned_workdir: root.clone(),
            output: root.join("wrong-route"),
            library: db.parent().unwrap().into(),
            snapshot_sha256: old,
            pilot: json!({}),
        };
        assert_eq!(
            run(q).unwrap_err().to_string(),
            "explicit_rehearsal_clone_only"
        );
        assert!(!root.join("wrong-route").exists());
    }
    #[test]
    fn configured_authority_core_commits_and_restores_only_owned_test_target() {
        let (root,db,out,staged)=fixture_named("rekordbox");
        fs::write(db.parent().unwrap().join("master.db.huaidj-writer.lock"),b"old-owner").unwrap();
        fs::write(db.parent().unwrap().join("huaidj-artwork-writer.lock"),b"").unwrap();
        let before=sha(&db).unwrap();
        let authority=crate::publisher::TargetAuthority::owned_test(&root,&db,&staged);
        let mut wrong=staged.clone(); wrong["updates"][0]["uuid"]=json!("foreign");
        assert!(install_target(&root,&db,&out,&before,&wrong,Some(&authority),||Ok(())).is_err());
        assert!(!out.join("backup").exists());
        let v=install_target(&root,&db,&out,&before,&staged,Some(&authority),||Ok(())).unwrap();
        assert_eq!(v["original_library_write"],true);
        assert!(restore(&root,&out,&root.join("wrong-restore")).is_err());
        restore_target(&root,&out,&root.join("authorized-restore"),Some(&authority)).unwrap();
        assert_eq!(sha(&db).unwrap(),before);
        assert_eq!(fs::read(db.parent().unwrap().join("master.db.huaidj-writer.lock")).unwrap(),b"old-owner");
    }
    #[test]
    fn configured_authority_core_failure_rolls_back_and_legacy_writer_is_respected() {
        let (root,db,out,staged)=fixture_named("rekordbox");
        let authority=crate::publisher::TargetAuthority::owned_test(&root,&db,&staged);
        let before=sha(&db).unwrap();
        let lockpath=db.parent().unwrap().join("master.db.huaidj-writer.lock");
        let busy=OpenOptions::new().create_new(true).write(true).share_mode(0).open(&lockpath).unwrap();
        assert!(install_target(&root,&db,&out,&before,&staged,Some(&authority),||Ok(())).unwrap_err().to_string().contains("compatible_library_writer_busy"));
        drop(busy);
        assert!(install_target(&root,&db,&out,&before,&staged,Some(&authority),||Err(anyhow!("independent PCM failed"))).is_err());
        assert_eq!(sha(&db).unwrap(),before);
        assert!(!db.parent().unwrap().join("share").exists());
        assert!(lockpath.exists());
    }
    #[test]
    fn bulk_copy_preserves_whole_tree_and_rejects_changed_source_and_overwrite() {
        let (root, db, _, _) = fixture();
        let library = db.parent().unwrap();
        fs::create_dir_all(library.join("empty/nested")).unwrap();
        let manifest = tree(library).unwrap();
        let dest = root.join("bulk-copy");
        fs::create_dir(&dest).unwrap();
        copy_tree(library, &dest, &manifest).unwrap();
        assert_eq!(tree(&dest).unwrap(), manifest);
        assert!(copy_tree(library, &dest, &manifest).is_err());
        assert_eq!(tree(&dest).unwrap(), manifest);
        fs::write(library.join("master.backup.db"), b"new-source").unwrap();
        let bad = root.join("stale-copy");
        fs::create_dir(&bad).unwrap();
        assert!(copy_tree(library, &bad, &manifest).is_err());
        assert_eq!(
            fs::read(library.join("master.backup.db")).unwrap(),
            b"new-source"
        );
        let unsafe_manifest = vec![json!({"relative":"../outside","sha256":"0".repeat(64)})];
        assert!(copy_tree(library, &bad, &unsafe_manifest).is_err());
        assert!(!root.join("outside").exists());
    }
    #[test]
    fn bulk_copy_rejects_hardlink_and_alternate_stream_without_target_write() {
        let (root, db, _, _) = fixture();
        let library = db.parent().unwrap();
        let manifest = tree(library).unwrap();
        fs::hard_link(
            library.join("master.backup.db"),
            root.join("external-alias"),
        )
        .unwrap();
        let dest = root.join("hardlink-copy");
        fs::create_dir(&dest).unwrap();
        assert!(copy_tree(library, &dest, &manifest).is_err());
        assert!(!dest.join("master.backup.db").exists());
        assert!(relative(&json!("existing.db:stream")).is_err());
    }
    #[test]
    fn closed_copy_commit_and_whole_restore_preserve_auxiliary_and_manual_fields() {
        let (root, db, out, staged) = fixture();
        let old = sha(&db).unwrap();
        let v = install(&root, &db, &out, &old, &staged, || Ok(())).unwrap();
        assert_eq!(v["status"], "completed_owned_rehearsal");
        assert_eq!(v["production_write"], false);
        assert_eq!(
            fs::read(db.parent().unwrap().join("old/artwork.jpg")).unwrap(),
            b"existing-image"
        );
        let c = open(&db, false).unwrap();
        assert_eq!(
            c.query_row("SELECT Rating FROM djmdContent WHERE ID='1'", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            5
        );
        drop(c);
        let r = restore(&root, &out, &root.join("restore-report")).unwrap();
        assert_eq!(r["status"], "restored_owned_rehearsal");
        assert_eq!(sha(&db).unwrap(), old);
        assert!(!db.parent().unwrap().join("share/huaidj-test").exists());
        assert_eq!(
            fs::read(db.parent().unwrap().join("master.backup.db")).unwrap(),
            b"auxiliary"
        );
    }
    #[test]
    fn failure_after_commit_rolls_back_db_and_new_assets() {
        let (root, db, out, staged) = fixture();
        let old = sha(&db).unwrap();
        assert!(install(&root, &db, &out, &old, &staged, || anyhow::bail!(
            "injected_readback_failure"
        ))
        .is_err());
        assert_eq!(sha(&db).unwrap(), old);
        assert!(!db.parent().unwrap().join("share/huaidj-test").exists());
        let r: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("rehearsal-failure.json")).unwrap()).unwrap();
        assert_eq!(r["rollback_verified"], true);
    }
    #[test]
    fn stale_identity_and_auxiliary_change_never_overwrite_user_edits() {
        let (root, db, out, mut staged) = fixture();
        let old = sha(&db).unwrap();
        staged["updates"][0]["uuid"] = json!("other");
        assert!(install(&root, &db, &out, &old, &staged, || Ok(())).is_err());
        assert_eq!(sha(&db).unwrap(), old);
        let (root, db, out, staged) = fixture();
        let old = sha(&db).unwrap();
        install(&root, &db, &out, &old, &staged, || Ok(())).unwrap();
        fs::write(
            db.parent().unwrap().join("master.backup.db"),
            b"new-user-data",
        )
        .unwrap();
        let after = sha(&db).unwrap();
        assert!(restore(&root, &out, &root.join("restore-report")).is_err());
        assert_eq!(sha(&db).unwrap(), after);
    }
    fn lock_record(writer: &str, pid: u32, started: u64, host: &str) -> Value {
        json!({"schema":crate::writer_lock::LOCK_SCHEMA,"writer":writer,"pid":pid,
            "process_started_100ns":started,"host":host,"created_unix_ms":1})
    }
    fn tmp_files(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect()
    }
    #[test]
    fn a_live_writer_still_refuses_and_only_a_stale_lock_is_taken_over_with_evidence() {
        // (1) A lock whose owner is alive right now: refuse, never take over.
        let (root, db, out, staged) = fixture();
        let old = sha(&db).unwrap();
        let lock = db.parent().unwrap().join("huaidj-cover-writer.lock");
        fs::write(
            &lock,
            serde_json::to_vec(&lock_record(
                "another live writer",
                std::process::id(),
                crate::writer_lock::current_process_start().unwrap(),
                &crate::writer_lock::host_name(),
            ))
            .unwrap(),
        )
        .unwrap();
        let refused = install(&root, &db, &out, &old, &staged, || Ok(())).unwrap_err().to_string();
        assert!(refused.contains(crate::writer_lock::REFUSED_OWNER_ALIVE), "{refused}");
        assert_eq!(sha(&db).unwrap(), old);
        assert!(!out.join("writer-lock-evidence.json").exists());
        let stored: Value = serde_json::from_slice(&fs::read(&lock).unwrap()).unwrap();
        assert_eq!(stored["writer"], "another live writer");
        // (2) The real stale lock bytes (b"0"): taken over, and the takeover is
        // recorded in the operation directory before the write continues.
        let (root, db, out, staged) = fixture();
        let old = sha(&db).unwrap();
        let lock = db.parent().unwrap().join("huaidj-cover-writer.lock");
        fs::write(&lock, b"0").unwrap();
        let v = install(&root, &db, &out, &old, &staged, || Ok(())).unwrap();
        assert_eq!(v["status"], "completed_owned_rehearsal");
        assert_ne!(sha(&db).unwrap(), old);
        let prepared: Value =
            serde_json::from_slice(&fs::read(out.join("rehearsal-prepared.json")).unwrap()).unwrap();
        assert_eq!(prepared["stale_writer_lock_takeover"]["lock"]["content_text"], "0");
        assert_eq!(
            prepared["stale_writer_lock_takeover"]["lock"]["sha256"],
            "5feceb66ffc86f38d952786c6d696c79c2dbc239dd4e91b46729d73a27fb57e9"
        );
        assert_eq!(
            prepared["stale_writer_lock_takeover"]["action"]["kind"],
            "exclusive_takeover"
        );
        assert_eq!(
            prepared["stale_writer_lock_takeover"]["action"]["old_content_preserved_in_this_record"],
            true
        );
        let evidence: Value =
            serde_json::from_slice(&fs::read(out.join("writer-lock-evidence.json")).unwrap()).unwrap();
        assert_eq!(evidence["schema"], crate::writer_lock::EVIDENCE_SCHEMA);
        assert_eq!(evidence["events"].as_array().unwrap().len(), 1);
        // (3) An existing asset namespace still refuses the whole write.
        let (root, db, out, staged) = fixture();
        let old = sha(&db).unwrap();
        fs::create_dir(db.parent().unwrap().join("share")).unwrap();
        fs::create_dir(db.parent().unwrap().join("share/huaidj-test")).unwrap();
        assert!(install(&root, &db, &out, &old, &staged, || Ok(())).is_err());
        assert_eq!(sha(&db).unwrap(), old);
    }
    #[test]
    fn legacy_mixtape_named_stale_locks_no_longer_block_the_library() {
        // Byte-identical copies of the two locks observed read-only on this
        // machine (2026-10-14): the pre-rename Mixtape names.
        let (root, db, out, staged) = fixture_named("rekordbox");
        let library = db.parent().unwrap().to_path_buf();
        let writer_lock = library.join("master.db.mixtape-writer.lock");
        let artwork_lock = library.join("mixtape-artwork-writer.lock");
        fs::write(&writer_lock, b"0").unwrap();
        fs::write(&artwork_lock, b"").unwrap();
        let old = sha(&db).unwrap();
        let authority = crate::publisher::TargetAuthority::owned_test(&root, &db, &staged);
        let v = install_target(&root, &db, &out, &old, &staged, Some(&authority), || Ok(())).unwrap();
        assert_eq!(v["original_library_write"], true);
        // Historical files stay present and byte-identical: judged, never deleted.
        assert_eq!(fs::read(&writer_lock).unwrap(), b"0");
        assert_eq!(fs::read(&artwork_lock).unwrap(), b"");
        let evidence: Value =
            serde_json::from_slice(&fs::read(out.join("writer-lock-evidence.json")).unwrap()).unwrap();
        let allowed = evidence["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["action"]["kind"] == "compatible_lock_stale_allowed")
            .count();
        assert!(allowed >= 2, "{evidence}");
        assert!(evidence["events"].as_array().unwrap().iter().any(|e| e["verdict"]["kind"] == "corrupt_or_legacy"));
        restore_target(&root, &out, &root.join("legacy-restore"), Some(&authority)).unwrap();
        assert_eq!(sha(&db).unwrap(), old);
        assert_eq!(fs::read(&writer_lock).unwrap(), b"0");
        // A legacy-named lock whose recorded owner is alive is still refused.
        let (root, db, out, staged) = fixture_named("rekordbox");
        let library = db.parent().unwrap().to_path_buf();
        fs::write(
            library.join("master.db.mixtape-writer.lock"),
            serde_json::to_vec(&lock_record(
                "live-legacy-owner",
                std::process::id(),
                crate::writer_lock::current_process_start().unwrap(),
                &crate::writer_lock::host_name(),
            ))
            .unwrap(),
        )
        .unwrap();
        let before = sha(&db).unwrap();
        let authority = crate::publisher::TargetAuthority::owned_test(&root, &db, &staged);
        let refused = install_target(&root, &db, &out, &before, &staged, Some(&authority), || Ok(()))
            .unwrap_err()
            .to_string();
        assert!(refused.contains(crate::writer_lock::REFUSED_OWNER_ALIVE), "{refused}");
        assert_eq!(sha(&db).unwrap(), before);
    }
    #[test]
    fn restore_db_replaces_atomically_and_never_leaves_a_half_written_database() {
        let (root, db, out, staged) = fixture();
        let library = db.parent().unwrap().to_path_buf();
        let old = sha(&db).unwrap();
        install(&root, &db, &out, &old, &staged, || Ok(())).unwrap();
        let after = sha(&db).unwrap();
        let live = fs::read(&db).unwrap();
        let backup = out.join("backup");
        let good = fs::read(backup.join("master.db")).unwrap();
        assert_ne!(live, good, "the backup holds the pre-install version");
        // A truncated backup (the disk filled up during the original backup):
        // the CAS gate must refuse before anything touches the live database.
        let mut truncated = good.clone();
        truncated.truncate(good.len() / 2);
        fs::write(backup.join("master.db"), &truncated).unwrap();
        let refused = restore_db(&db, &backup, &after, &old).unwrap_err().to_string();
        assert_eq!(refused, "restore_backup_CAS");
        assert_eq!(fs::read(&db).unwrap(), live);
        assert_eq!(sha(&db).unwrap(), after);
        assert!(tmp_files(&library).is_empty());
        // A publish that cannot be completed (another handle denies delete)
        // leaves the current database untouched and no staging file behind.
        let holder = OpenOptions::new().read(true).share_mode(1).open(&db).unwrap();
        assert!(restore_db(&db, &backup, &after, &old).is_err());
        drop(holder);
        assert_eq!(fs::read(&db).unwrap(), live);
        assert!(tmp_files(&library).is_empty());
        // Repair the interrupted backup: the retry then restores exact bytes.
        fs::write(backup.join("master.db"), &good).unwrap();
        assert_eq!(sha(&backup.join("master.db")).unwrap(), old);
        restore_db(&db, &backup, &after, &old).unwrap();
        assert_eq!(fs::read(&db).unwrap(), good);
        assert_eq!(sha(&db).unwrap(), old);
        assert!(tmp_files(&library).is_empty());
    }
    #[test]
    fn transaction_trigger_failure_and_changed_backup_are_safe() {
        let (root, db, out, mut staged) = fixture();
        let c = open(&db, true).unwrap();
        c.execute_batch("CREATE TRIGGER abort_cover BEFORE UPDATE OF ImagePath ON djmdContent BEGIN SELECT RAISE(ABORT,'owned_test_abort'); END;").unwrap();
        drop(c);
        staged["whole_database_before"] =
            fingerprint(&open(&db, false).unwrap(), &BTreeSet::new()).unwrap();
        let old = sha(&db).unwrap();
        assert!(install(&root, &db, &out, &old, &staged, || Ok(())).is_err());
        assert_eq!(sha(&db).unwrap(), old);
        assert!(!db.parent().unwrap().join("share/huaidj-test").exists());
        let (root, db, out, staged) = fixture();
        let old = sha(&db).unwrap();
        install(&root, &db, &out, &old, &staged, || Ok(())).unwrap();
        fs::write(out.join("backup/master.backup.db"), b"tampered-backup").unwrap();
        let after = sha(&db).unwrap();
        assert!(restore(&root, &out, &root.join("restore-report")).is_err());
        assert_eq!(sha(&db).unwrap(), after);
    }
    #[test]
    fn tampered_restore_result_and_path_cannot_redirect_writes() {
        let (root, db, out, staged) = fixture();
        let old = sha(&db).unwrap();
        install(&root, &db, &out, &old, &staged, || Ok(())).unwrap();
        let after = sha(&db).unwrap();
        let path = out.join("rehearsal-result.json");
        let mut v: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        v["database_after_sha256"] = json!(old);
        fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(restore(&root, &out, &root.join("restore-report")).is_err());
        assert_eq!(sha(&db).unwrap(), after);
        let (root, db, out, mut staged) = fixture();
        let old = sha(&db).unwrap();
        staged["updates"][0]["new_ImagePath"] = json!("/huaidj-test/../../master.db");
        assert!(install(&root, &db, &out, &old, &staged, || Ok(())).is_err());
        assert_eq!(sha(&db).unwrap(), old);
    }
    #[test]
    fn clone_catalog_does_not_accept_original_library_path() {
        let root = std::env::temp_dir().join("owned-rehearsal-scope");
        let q = crate::Export {
            schema: "mixtape.database-export-request.v1".into(),
            database: root.join("rekordbox/master.db"),
            database_sha256: "0".repeat(64),
            owned_workdir: root.clone(),
            output: root.join("output"),
            pin_media: false,
        };
        assert_eq!(
            crate::owned_rehearsal_catalog(q).unwrap_err().to_string(),
            "explicit_rehearsal_clone_only"
        );
    }
    #[test]
    #[ignore = "requires pinned author-owned CLI runtime; synthetic audio/images only; no native UI"]
    fn actual_cli_three_database_sources_commit_reject_and_restore() {
        use std::{
            io::Write,
            os::windows::process::CommandExt,
            process::{Command, Stdio},
        };
        let root = PathBuf::from(std::env::var("MIXTAPE_REHEARSAL_ROOT").unwrap());
        fs::create_dir(&root).unwrap();
        let exe = PathBuf::from(std::env::var("MIXTAPE_REHEARSAL_EXE").unwrap());
        let expected = std::env::var("MIXTAPE_REHEARSAL_EXE_SHA").unwrap();
        assert_eq!(sha(&exe).unwrap(), expected);
        let ffmpeg = exe.parent().unwrap().join("tools/conversion/ffmpeg.exe");
        assert_eq!(
            sha(&ffmpeg).unwrap(),
            "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3"
        );
        let library = root.join("rehearsal-library");
        fs::create_dir(&library).unwrap();
        let db = library.join("master.db");
        let c = open_new(&db);
        c.execute_batch("CREATE TABLE djmdContent(ID TEXT PRIMARY KEY,UUID TEXT,FolderPath TEXT,ImagePath TEXT,Rating INTEGER,Commnt TEXT,rb_local_deleted INTEGER);CREATE TABLE djmdCue(ID TEXT,ContentID TEXT,Comment TEXT);CREATE TABLE djmdSongPlaylist(ID TEXT,PlaylistID TEXT,ContentID TEXT,TrackNo INTEGER);").unwrap();
        let source_root = library.join("share");
        fs::create_dir(&source_root).unwrap();
        let media = root.join("media");
        fs::create_dir(&media).unwrap();
        let mut tracks = vec![];
        let mut pins = vec![];
        for i in 1..=3 {
            let wav = media.join(format!("自有合成-{i}.wav"));
            let samples = (0..4410)
                .map(|n| {
                    ((n as f64 * std::f64::consts::TAU * (200 + i * 70) as f64 / 44100.).sin()
                        * 4000.) as i16
                })
                .collect::<Vec<_>>();
            let mut f = fs::File::create(&wav).unwrap();
            f.write_all(b"RIFF").unwrap();
            f.write_all(&(36 + samples.len() as u32 * 2).to_le_bytes())
                .unwrap();
            f.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0").unwrap();
            f.write_all(&44100u32.to_le_bytes()).unwrap();
            f.write_all(&88200u32.to_le_bytes()).unwrap();
            f.write_all(b"\x02\0\x10\0data").unwrap();
            f.write_all(&(samples.len() as u32 * 2).to_le_bytes())
                .unwrap();
            for n in samples {
                f.write_all(&n.to_le_bytes()).unwrap();
            }
            drop(f);
            let art = source_root.join(format!("source-{i}.png"));
            let mut raw = vec![];
            for _ in 0..16 {
                raw.push(0);
                for _ in 0..16 {
                    raw.extend([i as u8 * 70, 100, 180]);
                }
            }
            let mut encoder =
                flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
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
            let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
            let mut ihdr = vec![];
            ihdr.extend(16u32.to_be_bytes());
            ihdr.extend(16u32.to_be_bytes());
            ihdr.extend([8, 2, 0, 0, 0]);
            chunk(&mut b, b"IHDR", &ihdr);
            chunk(&mut b, b"IDAT", &encoder.finish().unwrap());
            chunk(&mut b, b"IEND", &[]);
            fs::write(&art, b).unwrap();
            let id = i.to_string();
            let uuid = format!("target-{i}");
            let source = (i + 10).to_string();
            let source_uuid = format!("source-{i}");
            let relative = format!("/source-{i}.png");
            c.execute(
                "INSERT INTO djmdContent VALUES(?1,?2,?3,NULL,5,'人工目标备注',0)",
                rusqlite::params![id, uuid, wav.to_string_lossy()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO djmdContent VALUES(?1,?2,?3,?4,4,'来源备注',0)",
                rusqlite::params![source, source_uuid, wav.to_string_lossy(), relative],
            )
            .unwrap();
            c.execute(
                "INSERT INTO djmdCue VALUES(?1,?2,'保留cue')",
                rusqlite::params![format!("cue-{i}"), id],
            )
            .unwrap();
            c.execute(
                "INSERT INTO djmdSongPlaylist VALUES(?1,?2,?3,?4)",
                rusqlite::params![format!("placement-{i}"), "playlist", id, i],
            )
            .unwrap();
            let a = sha(&wav).unwrap();
            let image = sha(&art).unwrap();
            pins.extend([(wav.clone(), a.clone()), (art.clone(), image.clone())]);
            tracks.push(json!({"id":id,"uuid":uuid,"audio":wav,"audio_sha256":a,"artwork":art,"artwork_sha256":image,"reviewed_identity":"owned synthetic database same-audio image; role=source_image","source_record":{"id":source,"uuid":source_uuid,"audio_sha256":a,"image_path_before":relative,"artwork_root":source_root,"artwork_sha256":image}}));
        }
        drop(c);
        fs::write(
            library.join("masterPlaylists6.xml"),
            b"owned auxiliary fixture",
        )
        .unwrap();
        let original = sha(&db).unwrap();
        let original_tree = tree(&library).unwrap();
        let call = |label: &str, op: &str, q: Value, exit: i32| -> Value {
            let request = root.join(format!("{label}-request.json"));
            save(&request, &q).unwrap();
            assert_eq!(sha(&exe).unwrap(), expected);
            let o = Command::new(&exe)
                .args(["library", "database", op])
                .arg(&request)
                .arg(sha(&request).unwrap())
                .arg("--json")
                .creation_flags(0x08000000)
                .stdin(Stdio::null())
                .output()
                .unwrap();
            fs::write(root.join(format!("{label}-stdout.json")), &o.stdout).unwrap();
            fs::write(root.join(format!("{label}-stderr.log")), &o.stderr).unwrap();
            let v: Value = serde_json::from_slice(&o.stdout).unwrap();
            save(
                &root.join(format!("{label}-process.json")),
                &json!({"exit":o.status.code(),"backend_sha256":expected,"result":v}),
            )
            .unwrap();
            assert_eq!(o.status.code(), Some(exit), "{label}: {v}");
            v
        };
        let exported = root.join("exported");
        call(
            "export",
            "cover-rehearsal-catalog",
            json!({"schema":"mixtape.database-export-request.v1","database":db,"database_sha256":original,"owned_workdir":root,"output":exported,"pin_media":false}),
            0,
        );
        call(
            "actual-closed-export",
            "export",
            json!({"schema":"mixtape.database-export-request.v1","database":db,"database_sha256":original,"owned_workdir":root,"output":root.join("actual-closed-export"),"pin_media":false}),
            0,
        );
        let cat = exported.join("catalog.json");
        let pilot = json!({"schema":"mixtape.isolated-cover-pilot-request.v1","owned_workdir":root,"output":root.join("unused"),"snapshot":exported.join("master.db"),"snapshot_sha256":original,"catalog":cat,"catalog_sha256":sha(&cat).unwrap(),"ffmpeg":ffmpeg,"ffmpeg_sha256":sha(&ffmpeg).unwrap(),"tracks":tracks});
        let operation = root.join("operation");
        let request = json!({"schema":"mixtape.owned-cover-rehearsal-request.v1","owned_workdir":root,"library":library,"snapshot_sha256":original,"output":operation,"pilot":pilot});
        let mut stale = request.clone();
        stale["snapshot_sha256"] = json!("0".repeat(64));
        stale["output"] = json!(root.join("stale"));
        call("stale", "cover-rehearsal", stale, 2);
        assert_eq!(sha(&db).unwrap(), original);
        let v = call("commit", "cover-rehearsal", request.clone(), 0);
        assert_eq!(v["changes"].as_array().unwrap().len(), 3);
        assert_eq!(v["fresh_backup_restore_validated"], true);
        let rows = crate::values(
            &open(&db, false).unwrap(),
            "SELECT * FROM djmdContent ORDER BY ID",
        )
        .unwrap();
        assert_eq!(rows.len(), 6);
        assert_eq!(tree(&library).unwrap().len(), original_tree.len() + 9);
        let mut wrong = request.clone();
        wrong["output"] = json!(root.join("second-stale"));
        call("after-commit-stale", "cover-rehearsal", wrong, 2);
        let restore_op = json!({"schema":"mixtape.owned-cover-rehearsal-restore-request.v1","owned_workdir":root,"operation":operation,"output":root.join("restore-report")});
        call("restore", "cover-rehearsal-restore", restore_op, 0);
        assert_eq!(sha(&db).unwrap(), original);
        assert_eq!(tree(&library).unwrap(), original_tree);
        for (p, s) in pins {
            assert_eq!(sha(&p).unwrap(), s);
        }
        save(&root.join("ACTUAL_REHEARSAL_READBACK.json"),&json!({"backend_sha256":expected,"cli_cases":6,"synthetic_target_count":3,"content_rows":6,"derived_assets":9,"same_database_source_no_ncm":true,"whole_database_bytes_restored":true,"all_auxiliary_and_existing_assets_restored":true,"source_audio_and_images_unchanged":true,"actual_closed_export_with_rust_test_parent":true,"formal_database_write":false,"native_GUI":"NOT_RUN"})).unwrap();
    }
}
