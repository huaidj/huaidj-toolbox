use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub title: Option<String>,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub version: Option<String>,
    pub music_id: Option<String>,
    pub album_id: Option<String>,
    pub artist_ids: Vec<String>,
    pub id_namespace: Option<String>,
    pub duration_ms: Option<u64>,
    pub album_pic_url: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SourceFacts {
    pub provider: String,
    pub format: String,
    pub source_path: Option<String>,
    pub source_identity: Option<String>,
    pub source_len: u64,
    pub prefix_sha256: String,
    pub audio_offset: u64,
    pub metadata: Metadata,
    pub metadata_status: String,
    pub cover_bytes: Vec<u8>,
    pub cover_sha256: Option<String>,
    pub cover_mime: Option<String>,
    pub cover_width: Option<u32>,
    pub cover_height: Option<u32>,
    pub cover_validation: String,
    pub status: String,
    pub reasons: Vec<String>,
    pub network: String,
}
pub type ResolveError = String;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExistingTrack {
    pub track_id: String,
    pub uuid: String,
    pub path: String,
    pub file_identity: Option<String>,
    pub file_sha256: Option<String>,
    pub metadata: Metadata,
    pub old_image_path: Option<String>,
    pub service_id: u32,
    pub cue_fingerprint: String,
    pub grid_fingerprint: String,
    pub playlist_fingerprint: String,
    pub rating: Option<u32>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedLineage {
    pub source_prefix_sha256: String,
    pub target_sha256: String,
    pub target_file_identity: String,
    pub target_path: String,
    pub receipt_sha256: String,
    pub hash_scope: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub full_lineage: Option<crate::lineage::FullLineageEvidence>,
    pub provider: String,
    pub source_metadata: Metadata,
    pub cover_width: Option<u32>,
    pub cover_height: Option<u32>,
    pub source_prefix_sha256: String,
    pub source_path: Option<String>,
    pub source_identity: Option<String>,
    pub cover_sha256: String,
    pub cover_mime: String,
    pub cover_validation: String,
    pub match_class: String,
    pub confidence: String,
    pub reasons: Vec<String>,
    pub provenance: String,
    pub artwork_rights: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackDecision {
    pub target_observation: Option<crate::target_audio::TargetFileFacts>,
    pub protected_track: ExistingTrack,
    pub candidates: Vec<Candidate>,
    pub status: String,
    pub write_eligible: bool,
    pub reasons: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryPlan {
    pub target_probe_request: Option<crate::target_audio::TargetProbeRequest>,
    pub target_observations: Vec<crate::target_audio::TargetFileFacts>,
    pub matching_sources: Vec<SourceFacts>,
    pub matching_tracks: Vec<ExistingTrack>,
    pub prefix_lineage: Vec<VerifiedLineage>,
    pub full_lineage_inputs: Vec<crate::lineage::FullLineageEvidence>,
    pub schema: String,
    pub adapter_version: String,
    pub input_sha256: String,
    pub plan_sha256: String,
    pub scope_count: usize,
    pub processed_count: usize,
    pub unresolved_count: usize,
    pub unprocessed_count: usize,
    pub review_count: usize,
    pub complete: bool,
    pub decisions: Vec<TrackDecision>,
    pub network: String,
    pub changed_count: usize,
    pub artworks: std::collections::BTreeMap<String, Vec<u8>>,
    pub file_embedded_artwork: bool,
    pub rb_cache_and_reference: bool,
    pub rb_ui_visible: bool,
}
