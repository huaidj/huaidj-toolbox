//! Ordinary task guard adapter; no database or historical cover writer.
use anyhow::{anyhow, Result};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};
pub fn no_links(path: &Path) -> Result<()> {
    huaidj_identity_cover::source_index::no_links(path).map_err(|e| anyhow!(e))
}
pub fn sha256(path: &Path) -> Result<String> {
    no_links(path)?;
    // One full-file hash pass is one stage: renew before it so an earlier long
    // stage cannot starve it; the per-chunk checkpoint below keeps it bounded.
    crate::conversion_cancel::renew();
    let mut source = File::open(path)?;
    let mut h = Sha256::new();
    let mut b = [0; 65536];
    loop {
        crate::conversion_cancel::checkpoint()?;
        let n = source.read(&mut b)?;
        if n == 0 {
            break;
        }
        h.update(&b[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}
