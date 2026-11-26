//! Observations of validated owned workflow roots, independent of terminal success.
use huaidj_audio_prepare::{own_dirs, OwnedFile};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
type Inventory = BTreeMap<PathBuf, Value>;
#[derive(Default)]
pub struct Effects {
    root: Option<PathBuf>,
    before: Option<std::result::Result<Inventory, String>>,
    sandbox: bool,
}
fn observe(root: &Path) -> std::result::Result<Inventory, String> {
    fn walk(
        dir: &Path,
        root: &Path,
        out: &mut Inventory,
        depth: usize,
    ) -> std::result::Result<(), String> {
        if depth > 32 || out.len() > 8192 {
            return Err("effect_inventory_limit".into());
        }
        let _pins = own_dirs(dir)?;
        out.insert(dir.to_path_buf(), json!({"path":dir,"kind":"directory"}));
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            if out.len() >= 8192 {
                return Err("effect_inventory_limit".into());
            }
            let entry = entry.map_err(|e| e.to_string())?;
            let p = entry.path();
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir() {
                walk(&p, root, out, depth + 1)?;
            } else {
                let f = OwnedFile::open(&p)?;
                let mut fact = f.fact();
                fact["kind"] = json!("file");
                fact["relative_path"] = json!(p.strip_prefix(root).map_err(|e| e.to_string())?);
                out.insert(p, fact);
            }
        }
        Ok(())
    }
    let _parent = own_dirs(root.parent().ok_or("effect_parent")?)?;
    let mut out = Inventory::new();
    if root.try_exists().map_err(|e| e.to_string())? {
        walk(root, root, &mut out, 0)?;
    }
    Ok(out)
}
impl Effects {
    // Called only after workflow scope validation, immediately before a write API.
    pub fn begin(&mut self, root: &Path, sandbox: bool) {
        self.root = Some(root.to_path_buf());
        self.sandbox = sandbox;
        self.before = Some(observe(root));
    }
    pub fn finish(&self, value: &Value) -> Value {
        let Some(root) = &self.root else {
            return json!({"schema":"mixtape.library-side-effects.v1","write_phase_entered":false,"observation":"not_observed","reason":"workflow did not reach a validated write phase; existing workspace counts are unknown","destination_copies":{"observation":"not_observed"},"internal_work_files":{"observation":"not_observed"}});
        };
        let after = observe(root);
        let (before, after) = match (self.before.as_ref().unwrap(), &after) {
            (Ok(b), Ok(a)) => (b, a),
            (b, a) => {
                return json!({"schema":"mixtape.library-side-effects.v1","write_phase_entered":true,"root":root,"observation":"unknown","before_error":b.as_ref().err(),"after_error":a.as_ref().err(),"destination_copies":{"observation":"unknown"},"internal_work_files":{"observation":"unknown"}})
            }
        };
        let destination = |p: &Path| self.sandbox && p.starts_with(root.join("output"));
        let classify = |is_destination: bool| {
            let files = |inventory: &Inventory| {
                inventory
                    .iter()
                    .filter(|(p, v)| v["kind"] == "file" && destination(p) == is_destination)
                    .map(|(_, v)| v.clone())
                    .collect::<Vec<_>>()
            };
            let created = after
                .iter()
                .filter(|(p, v)| {
                    v["kind"] == "file"
                        && destination(p) == is_destination
                        && !before.contains_key(*p)
                })
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>();
            let modified = after
                .iter()
                .filter(|(p, v)| {
                    v["kind"] == "file"
                        && destination(p) == is_destination
                        && before.get(*p).is_some_and(|old| old != *v)
                })
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>();
            let removed = before
                .iter()
                .filter(|(p, v)| {
                    v["kind"] == "file"
                        && destination(p) == is_destination
                        && !after.contains_key(*p)
                })
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>();
            let b = files(before);
            let a = files(after);
            json!({"observation":"observed","before_file_count":b.len(),"after_file_count":a.len(),"created_file_count":created.len(),"modified_file_count":modified.len(),"removed_file_count":removed.len(),"before_files":b,"after_files":a,"created_files":created,"modified_files":modified,"removed_files":removed})
        };
        let created_dirs = after
            .iter()
            .filter(|(p, v)| v["kind"] == "directory" && !before.contains_key(*p))
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>();
        let stage = after
            .iter()
            .filter(|(p, v)| v["kind"] == "file" && p.starts_with(root.join("control/staging")))
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>();
        let owned = match value.get("safe_copy") {
            Some(v) => json!({"observation":"safe_copy_reported","counts":v}),
            None => {
                json!({"observation":"unknown","reason":"no complete SafeCopy ownership report available for this terminal outcome"})
            }
        };
        json!({"schema":"mixtape.library-side-effects.v1","write_phase_entered":true,"root":root,"observation":"observed","destination_copies":classify(true),"internal_work_files":classify(false),"created_directory_count":created_dirs.len(),"created_directories":created_dirs,"retained_stage_files":stage,"owned_destination_counters":owned,"count_semantics":"destination_copies observes physical files under sandbox/output; internal_work_files observes input/control/staging or preview artifacts; only SafeCopy reports attest ownership. created/modified are endpoint observations during this invocation, not historical totals or writer attribution; concurrent external changes may be observed"})
    }
}
