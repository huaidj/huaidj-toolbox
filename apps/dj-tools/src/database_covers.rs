// SPDX-License-Identifier: GPL-3.0-or-later
//! Recover the selected record's existing artwork without an encrypted source.
//! The database association is evidence for review, never recording identity.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_identity_cover::public_source::{acquisition, origin};

fn require(ok: bool, why: &str) -> Result<()> { if ok { Ok(()) } else { Err(why.into()) } }
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {v[key].as_str().ok_or_else(||format!("资料库封面资料缺失：{key}"))}
fn fault<T>(r: std::result::Result<T,huaidj_identity_cover::public_source::transport::Fault>) -> Result<T> {r.map_err(|e|format!("{}:{}",e.reason,e.stage))}
fn normalized(p:&str)->String {p.replace('\\',"/").to_lowercase()}
fn pinned(f:&Value)->Result<ReadOnlyFile> {
    let p=ReadOnlyFile::open(Path::new(text(f,"path")?))?;
    require(p.fact()["sha256"]==f["sha256"],"资料库封面依据已变化，请重新读取")?;
    Ok(p)
}
fn document(p:&ReadOnlyFile)->Result<Value> {let v=serde_json::from_slice(&p.raw_limit(32*1024*1024)?).map_err(|e|e.to_string())?;p.check()?;Ok(v)}
fn artwork_path(database:&str,raw:&str)->Result<PathBuf> {
    let raw=raw.replace('\\',"/");
    let rel=PathBuf::from(raw.trim_start_matches('/'));
    require(rel.components().all(|c|matches!(c,std::path::Component::Normal(_))),"资料库图片路径超出封面目录")?;
    let parts=rel.components().map(|c|c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
    require(parts.len()>=3 && parts[0]=="pioneer" && parts[1]=="artwork","资料库图片路径超出封面目录")?;
    Ok(Path::new(database).parent().ok_or("资料库目录缺失")?.join("share").join(rel))
}

pub(super) fn append(c:&Controller,report:&mut Value)->Result<()> {
    let existing=report["existing_objects"].as_array().cloned().unwrap_or_default();
    if existing.is_empty(){return Ok(());}
    let library=c.library.as_ref().ok_or("请先读取曲库")?;
    let ledger_dir=PathBuf::from(text(report,"history_ledger")?);
    let history_root=ledger_dir.parent().ok_or("封面记录目录缺失")?;
    huaidj_audio_prepare::validate_owned_output(&c.state,&ledger_dir)?;
    let ledger_pin=ReadOnlyFile::open(&ledger_dir.join("history-ledger.json"))?;
    let ledger=document(&ledger_pin)?;
    fault(origin::verify_history_document(history_root,&ledger_dir,&ledger))?;
    require(ledger["inventory"]==report["inventory"] && ledger["inventory_sha256"]==library["inventory_sha256"],"资料库与封面记录不一致")?;
    let inventory=pinned(&json!({"path":ledger["inventory"],"sha256":ledger["inventory_sha256"]}))?;
    let catalog_pin=pinned(&json!({"path":ledger["catalog"],"sha256":ledger["catalog_sha256"]}))?;
    let catalog=document(&catalog_pin)?;
    require(catalog["database_sha256"]==library["database_sha256"],"资料库封面快照不一致")?;
    let audit_pin=pinned(&json!({"path":ledger["audit"],"sha256":ledger["audit_sha256"]}))?;
    let audit=document(&audit_pin)?;
    let records=catalog["tables"]["djmdContent"].as_array().ok_or("资料库曲目记录缺失")?;
    let references=audit["existing_references"].as_array().ok_or("资料库封面复核范围缺失")?;
    let mut outcomes=vec![];
    for row in existing {
        if c.cancel.load(Ordering::SeqCst){break;}
        let result=(||->Result<(Value,Value)> {
            require(library["objects"].as_array().is_some_and(|a|a.iter().any(|v|v["object_ref"]==row["object_ref"] && v["track_id"]==row["track_id"] && v["uuid"]==row["uuid"] && v["path"]==row["path"])),"曲目不在所选歌单")?;
            let refs=references.iter().filter(|v|v["id"]==row["track_id"] && v["uuid"]==row["uuid"]).collect::<Vec<_>>();
            require(refs.len()==1,"资料库封面排除依据不唯一")?;
            require(!huaidj_identity_cover::history::audio_read_excluded(refs[0],&audit),"这首音乐已排除，保留原件")?;
            let found=records.iter().filter(|v|v["ID"]==row["track_id"] && v["UUID"]==row["uuid"] && v["rb_local_deleted"].as_i64().unwrap_or(0)==0).collect::<Vec<_>>();
            require(found.len()==1,"资料库曲目身份不唯一")?;
            let record=found[0];
            require(record["ImagePath"]==row["cover_path"] && normalized(text(record,"FolderPath")?)==normalized(text(&row,"path")?),"资料库图片与曲目关联不一致")?;
            let original=artwork_path(text(library,"database")?,text(record,"ImagePath")?)?;
            huaidj_identity_cover::source_index::no_links(&original)?;
            let image=ReadOnlyFile::open(&original)?;
            let bytes=image.raw_limit(8*1024*1024)?;
            let (mime,width,height)=huaidj_identity_cover::validate_image(&bytes).ok_or("资料库图片未通过格式检查")?;
            let dir=c.job(&c.state.join("资料库封面"))?;
            let copy=dir.join(if mime=="image/png"{"artwork.png"}else{"artwork.jpg"});
            image.intake_copy(&copy)?;image.check()?;
            let copied=ReadOnlyFile::open(&copy)?;
            let candidate=json!({"kind":"current_record_database_artwork","source_id":row["track_id"],"source_uuid":row["uuid"],"record_cover_path":row["cover_path"],"image_sha256":copied.fact()["sha256"],"recording_identity":"unknown","verified_identifier":false});
            let mut proof=json!({"schema":"mixtape.database-artwork-copy.v1","owned_workdir":c.state,"session":dir,"target":row,"candidate":candidate,"database_sha256":library["database_sha256"],"inventory":inventory.fact(),"catalog":catalog_pin.fact(),"audit":audit_pin.fact(),"history_ledger":ledger_pin.fact(),"source_image":image.fact(),"image":copied.fact(),"automatic_apply":false,"source_write":false,"rb_write":false,"verified_identifier":false});
            fault(origin::seal_database_artwork_copy(&c.state,&dir,&mut proof))?;
            fault(acquisition::save(&dir.join("database-artwork.json"),&proof))?;
            let evidence=ReadOnlyFile::open(&dir.join("database-artwork.json"))?;
            let item=json!({"state":"review_required","image":{"path":copy,"sha256":copied.fact()["sha256"],"width":width,"height":height,"mime":mime},"candidate":candidate,"database_source":{"session":dir,"proof":evidence.fact()},"eligible":false,"verified_identifier":false,"front_role_verified":false});
            let mut displayed=row.clone();displayed["history"]=json!({"state":"database_artwork_review_required","excluded":false,"raw_metadata":{"title":row["title"],"artist":row["artist"],"album":row["album"]},"audio_snapshot_sha256":null,"verified_identifier":false});
            Ok((displayed,json!({"object_ref":row["object_ref"],"track_id":row["track_id"],"uuid":row["uuid"],"candidates":[item],"reason":null,"eligible":false})))
        })();
        match result {
            Ok((displayed,entry))=>{
                report["objects"].as_array_mut().ok_or("封面曲目清单缺失")?.push(displayed);
                report["local_index"]["entries"].as_array_mut().ok_or("封面图片清单缺失")?.push(entry.clone());
                outcomes.push(entry);
            },
            Err(reason)=>outcomes.push(json!({"object_ref":row["object_ref"],"track_id":row["track_id"],"uuid":row["uuid"],"state":"held","reason":reason,"candidates":[]})),
        }
    }
    let ready=outcomes.iter().filter(|v|v["candidates"].as_array().is_some_and(|a|!a.is_empty())).count();
    report["local_index"]["ready_images"]=json!(report["local_index"]["ready_images"].as_u64().unwrap_or(0)+ready as u64);
    report["database_artwork_index"]=json!({"entries":outcomes,"ready_images":ready,"cancelled":c.cancel.load(Ordering::SeqCst),"audio_read_attempts":0,"network_requests":0,"source_write":false,"rb_write":false});
    if ready>0 {report["summary_text"]=json!(format!("已读取所选范围 {} 张资料库封面，无需加密原文件。查看并确认图片后可创建保留原编码的新副本；歌曲发行版本与软件显图仍待验证。",ready));}
    for p in [&ledger_pin,&inventory,&catalog_pin,&audit_pin]{p.check()?;}
    Ok(())
}

pub(super) fn verify(c:&Controller,row:&Value,item:&Value)->Result<()> {
    let source=&item["database_source"];
    let dir=PathBuf::from(text(source,"session")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,&dir)?;
    require(source["proof"]["path"]==json!(dir.join("database-artwork.json")),"资料库封面依据路径不一致")?;
    let pin=pinned(&source["proof"])?;let proof=document(&pin)?;
    fault(origin::verify_database_artwork_copy(&c.state,&dir,&proof))?;
    let mut raw=row.clone();raw.as_object_mut().ok_or("曲目资料缺失")?.remove("history");
    require(proof["target"]==raw && proof["candidate"]==item["candidate"] && proof["image"]["path"]==item["image"]["path"] && proof["image"]["sha256"]==item["image"]["sha256"],"资料库图片与当前曲目不一致")?;
    require(c.library.as_ref().is_some_and(|v|v["database_sha256"]==proof["database_sha256"]),"当前曲库已变化")?;
    for key in ["inventory","catalog","audit","history_ledger","source_image","image"]{pinned(&proof[key])?.check()?;}
    pin.check()
}

#[cfg(test)] mod tests {
    use super::*;
    fn fixture(excluded:bool,cover_path:&str)->(Controller,Value,PathBuf) {
        let state=std::env::temp_dir().join(format!("database-covers-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&state).unwrap();
        let c=Controller::new(Tool::Prepare,state.join("unused-backend.exe"),state.clone()).unwrap();
        let dir=state.join("ledger");fs::create_dir(&dir).unwrap();
        let db=state.join("library/master.db");fs::create_dir_all(db.parent().unwrap().join("share/PIONEER/Artwork/x")).unwrap();
        let image=db.parent().unwrap().join("share/PIONEER/Artwork/x/artwork.png");
        fs::write(&image,base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aCfoAAAAASUVORK5CYII=").unwrap()).unwrap();
        let row=json!({"object_ref":"rb-1-u1","track_id":"1","uuid":"u1","path":state.join("absent.wav"),"title":"Original Remix","artist":"Artist","album":"Album","cover_path":cover_path,"cover_state":"existing_reference_unverified_current_image","manual_rating":4,"notes":"保留备注 é Ａ 😀"});
        let catalog=dir.join("catalog.json");acquisition::save(&catalog,&json!({"database_sha256":"snapshot","tables":{"djmdContent":[{"ID":"1","UUID":"u1","FolderPath":row["path"],"ImagePath":cover_path,"rb_local_deleted":0}]}})).unwrap();
        let inventory=dir.join("inventory.json");acquisition::save(&inventory,&json!({"source_assertions":{"catalog_sha256":ReadOnlyFile::open(&catalog).unwrap().fact()["sha256"]}})).unwrap();
        let audit=dir.join("audit.json");acquisition::save(&audit,&json!({"summary":{"schema":"MixtapeOfflineCoverCoverageAudit.v1.1","initial_read_policy":"mixtape.library-initial-read-policy.v1"},"existing_references":[{"id":"1","uuid":"u1","category":if excluded{"inherited_audio_read_exclusion"}else{"local_sources_not_checked"},"audio_readability":"not_checked_explicit_selected_read_only"}]})).unwrap();
        let mut ledger=json!({"schema":"mixtape.history-cover-ledger.v1","owned_workdir":state,"session":dir,"inventory":inventory,"inventory_sha256":ReadOnlyFile::open(&inventory).unwrap().fact()["sha256"],"catalog":catalog,"catalog_sha256":ReadOnlyFile::open(&catalog).unwrap().fact()["sha256"],"audit":audit,"audit_sha256":ReadOnlyFile::open(&audit).unwrap().fact()["sha256"]});
        origin::seal_history_document(&state,&dir,&mut ledger).unwrap();acquisition::save(&dir.join("history-ledger.json"),&ledger).unwrap();
        let mut c=c;c.library=Some(json!({"database":db,"database_sha256":"snapshot","inventory_sha256":ledger["inventory_sha256"],"objects":[row]}));
        let report=json!({"history_ledger":dir,"inventory":inventory,"objects":[],"existing_objects":[row],"local_index":{"entries":[],"ready_images":0}});
        (c,report,image)
    }
    #[test] fn existing_record_artwork_is_reviewable_without_any_audio_or_encrypted_source() {
        let(c,mut r,_)=fixture(false,"/PIONEER/Artwork/x/artwork.png");let before=r["existing_objects"][0].clone();
        append(&c,&mut r).unwrap();assert_eq!(r["local_index"]["ready_images"],1);assert_eq!(r["database_artwork_index"]["audio_read_attempts"],0);
        let mut row=r["objects"][0].clone();row.as_object_mut().unwrap().remove("history");assert_eq!(row,before);
        assert!(!Path::new(before["path"].as_str().unwrap()).exists());verify(&c,&r["objects"][0],&r["local_index"]["entries"][0]["candidates"][0]).unwrap();
    }
    #[test] fn excluded_existing_identity_does_not_read_or_copy_its_picture() {
        let(c,mut r,image)=fixture(true,"/PIONEER/Artwork/x/artwork.png");fs::write(image,b"invalid image proves this branch is not read").unwrap();
        append(&c,&mut r).unwrap();assert_eq!(r["objects"],json!([]));assert_eq!(r["local_index"]["ready_images"],0);
        assert_eq!(r["database_artwork_index"]["entries"][0]["reason"],"这首音乐已排除，保留原件");assert!(!c.state.join("资料库封面").exists());
    }
    #[test] fn unrelated_record_and_parent_path_are_held_before_image_copy() {
        let(c,mut r,_)=fixture(false,"/PIONEER/Artwork/../x/artwork.png");append(&c,&mut r).unwrap();assert_eq!(r["local_index"]["ready_images"],0);assert!(!c.state.join("资料库封面").exists());
        let(c,mut r,_)=fixture(false,"/PIONEER/Artwork/x/artwork.png");r["existing_objects"][0]["uuid"]=json!("another");append(&c,&mut r).unwrap();assert_eq!(r["objects"],json!([]));assert!(!c.state.join("资料库封面").exists());
    }
    #[test] fn changed_original_image_or_candidate_identity_cannot_use_saved_association() {
        let(c,mut r,image)=fixture(false,"/PIONEER/Artwork/x/artwork.png");append(&c,&mut r).unwrap();
        let row=&r["objects"][0];let item=&r["local_index"]["entries"][0]["candidates"][0];
        let mut changed=item.clone();changed["candidate"]["source_uuid"]=json!("other");assert!(verify(&c,row,&changed).is_err());
        fs::write(image,b"changed after preview").unwrap();assert!(verify(&c,row,item).is_err());
    }
    #[test] fn copy_seal_rejects_tampering_and_other_authority_domains() {
        let(c,mut r,_)=fixture(false,"/PIONEER/Artwork/x/artwork.png");append(&c,&mut r).unwrap();
        let item=&r["local_index"]["entries"][0]["candidates"][0];let dir=Path::new(item["database_source"]["session"].as_str().unwrap());
        let proof=document(&ReadOnlyFile::open(&dir.join("database-artwork.json")).unwrap()).unwrap();
        assert!(origin::verify_history_document(&c.state,dir,&proof).is_err());
        let mut changed=proof;changed["verified_identifier"]=json!(true);assert!(origin::verify_database_artwork_copy(&c.state,dir,&changed).is_err());
        assert!(origin::seal_database_artwork_copy(&c.state,dir,&mut changed).is_err());
    }
    #[test] fn selected_cover_action_upgrades_old_saved_scope_once_without_audio_or_network() {
        let (mut c,mut old,_)=fixture(false,"/PIONEER/Artwork/x/artwork.png");
        old["adapter_task"]=json!("cover");old["adapter_playlist_id"]=json!("playlist");old["adapter_database_sha256"]=json!("snapshot");
        let session=c.state.join("history-base/scope");fs::create_dir_all(&session).unwrap();old["history_session"]=json!(session);
        c.library.as_mut().unwrap()["worklist_scope"]=json!({"playlist_id":"playlist"});
        c.last=Some(old);cover_queue::checkpoint(&c).unwrap();c.last=None;
        c.perform_inner(Action::Cover{playlist:Some("playlist".into())},&|_|panic!("cached metadata must not invoke an audio or network backend")).unwrap();
        let first=c.last.clone().unwrap();
        assert_eq!(first["database_artwork_index"]["ready_images"],1);
        assert_eq!(first["objects"].as_array().unwrap().len(),1);
        assert_eq!(first["local_index"]["entries"].as_array().unwrap().len(),1);
        assert_eq!(first["database_artwork_index"]["audio_read_attempts"],0);
        let copied=fs::read_dir(c.state.join("资料库封面")).unwrap().count();
        c.perform_inner(Action::Cover{playlist:Some("playlist".into())},&|_|panic!("restored candidates must not be reread")).unwrap();
        assert_eq!(c.last.as_ref().unwrap()["database_artwork_index"],first["database_artwork_index"]);
        assert_eq!(fs::read_dir(c.state.join("资料库封面")).unwrap().count(),copied);
    }
}
