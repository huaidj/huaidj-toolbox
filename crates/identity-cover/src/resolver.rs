use crate::*;
/// Capability boundary shared by task-oriented products, not separate format tools.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ProviderCapabilities {
    pub provider: &'static str,
    pub format: &'static str,
    pub header_only: bool,
    pub network: &'static str,
    pub audio_decryption: bool,
}
pub trait LocalCoverResolver {
    fn capabilities(&self) -> ProviderCapabilities;
    fn inspect(
        &self,
        path: &std::path::Path,
        max_file_bytes: u64,
    ) -> Result<SourceFacts, ResolveError>;
}
pub struct NcmLocalResolver;
impl LocalCoverResolver for NcmLocalResolver {
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider: "ncm_local",
            format: "ncm",
            header_only: true,
            network: "not_run",
            audio_decryption: false,
        }
    }
    fn inspect(
        &self,
        path: &std::path::Path,
        max_file_bytes: u64,
    ) -> Result<SourceFacts, ResolveError> {
        crate::source_index::inspect_path(path, max_file_bytes)
    }
}
/// Deliberate interface only: caller cannot enable remote access in this pilot.
pub trait RemoteCoverProvider {
    fn request(&self, _metadata: &Metadata) -> Result<(), ResolveError>;
}
pub struct NetworkNotRun;
impl RemoteCoverProvider for NetworkNotRun {
    fn request(&self, _: &Metadata) -> Result<(), ResolveError> {
        Err("network_not_run".into())
    }
}
