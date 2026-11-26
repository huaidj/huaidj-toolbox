//! Original artwork and portable links. Never searches by artist/song name.
use crate::cover_sync::{no_links, sha256};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
pub const MAX_IMAGE: usize = 20 * 1024 * 1024;
pub fn extension(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
        ".png"
    } else {
        ".jpg"
    }
}
pub fn image(bytes: &[u8]) -> bool {
    bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) || bytes.starts_with(&[0xff, 0xd8, 0xff])
}
pub fn read_image(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    ensure!(
        file.metadata()?.len() <= MAX_IMAGE as u64,
        "封面图片超过 20 MiB"
    );
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_IMAGE && image(&bytes),
        "封面图片不是有效 JPEG/PNG 或超过 20 MiB"
    );
    Ok(bytes)
}
pub fn link_path(audio: &Path) -> PathBuf {
    PathBuf::from(format!("{}.cover.json", audio.display()))
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "PascalCase")]
struct Link {
    schema: String,
    audio_file: String,
    audio_sha256: String,
    image_file: String,
    image_sha256: String,
}
fn read_link(path: &Path) -> Result<Link> {
    let mut bytes = Vec::new();
    File::open(path)?.take(16385).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 16384, "封面配套信息超过 16 KiB");
    Ok(serde_json::from_slice(&bytes)?)
}
pub(crate) fn retained_path(audio: &Path) -> Result<Option<PathBuf>> {
    let link = link_path(audio);
    if !link.exists() {
        return Ok(None);
    }
    let result = (|| -> Result<PathBuf> {
        let data = read_link(&link)?;
        let folder = audio.parent().context("audio folder missing")?;
        let components: Vec<_> = data.image_file.split(['/', '\\']).collect();
        ensure!(
            data.schema == "mixtape.audio-artwork-link.v1"
                && data.audio_file == audio.file_name().unwrap_or_default().to_string_lossy()
                && !data.image_file.is_empty()
                && !data.image_file.starts_with(['/', '\\'])
                && !data.image_file.contains(':')
                && components.iter().all(|s| !matches!(*s, "" | "." | ".."))
                && sha256(audio)? == data.audio_sha256,
            "cover link identity mismatch"
        );
        // Check below the audio's parent only: read-only source directory aliases remain allowed.
        let mut path = folder.to_path_buf();
        for component in components {
            path.push(component);
            let m = fs::symlink_metadata(&path)?;
            ensure!(!m.file_type().is_symlink(), "linked cover path");
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(m.file_attributes() & 0x400 == 0, "reparse cover path");
            }
        }
        let bytes = read_image(&path)?;
        use sha2::{Digest, Sha256};
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == data.image_sha256,
            "cover hash mismatch"
        );
        Ok(path)
    })();
    result.map(Some).map_err(|e| {
        anyhow::anyhow!(
            "原封面配套文件缺失或已改变。请恢复整个输出文件夹，或重新从原始音乐转换。 {e}"
        )
    })
}
pub fn read_retained(audio: &Path) -> Result<Option<Vec<u8>>> {
    retained_path(audio)?
        .map(|path| read_image(&path))
        .transpose()
}
pub fn preserve(folder: &Path, bytes: &[u8]) -> Result<(PathBuf, String)> {
    ensure!(
        bytes.len() <= MAX_IMAGE && image(bytes),
        "原封面不是有效 JPEG/PNG 或超过 20 MiB"
    );
    use sha2::{Digest, Sha256};
    let hash = format!("{:x}", Sha256::digest(bytes));
    let directory = folder.join("cover-sources");
    no_links(&directory)?;
    fs::create_dir_all(&directory)?;
    let path = directory.join(format!("{hash}{}", extension(bytes)));
    no_links(&path)?;
    if path.exists() {
        ensure!(sha256(&path)? == hash, "原封面归档文件哈希不一致，未覆盖");
        return Ok((path, hash));
    }
    if let Err(e) = write_new(&path, bytes) {
        if !sha256(&path).is_ok_and(|h| h == hash) {
            return Err(e);
        }
    }
    ensure!(sha256(&path)? == hash, "原封面归档校验失败");
    Ok((path, hash))
}
pub(crate) fn link_bytes(
    audio: &Path,
    picture: &Path,
    hash: &str,
    audio_hash: &str,
) -> Result<Vec<u8>> {
    ensure!(sha256(picture)? == hash, "原封面归档哈希改变，拒绝关联");
    let folder = audio.parent().context("audio parent missing")?;
    let relative = picture
        .strip_prefix(folder)
        .context("original picture outside output")?;
    let data = Link {
        schema: "mixtape.audio-artwork-link.v1".into(),
        audio_file: audio
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        audio_sha256: audio_hash.into(),
        image_file: relative.to_string_lossy().into(),
        image_sha256: hash.into(),
    };
    Ok(serde_json::to_vec_pretty(&data)?)
}
pub fn write_link(audio: &Path, picture: &Path, hash: &str) -> Result<String> {
    let bytes = link_bytes(audio, picture, hash, &sha256(audio)?)?;
    let data: Link = serde_json::from_slice(&bytes)?;
    let path = link_path(audio);
    no_links(&path)?;
    if path.exists() {
        let existing = read_link(&path)?;
        ensure!(
            existing == data,
            "已有封面配套信息与当前文件不符，未覆盖。请换一个输出目录重试。"
        );
    } else {
        write_new(&path, &bytes)?;
    }
    Ok(data.audio_sha256)
}
pub fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    write_with(path, |file| Ok(file.write_all(bytes)?))
}
/// One synced, no-clobber publisher for bytes and streamed JSON alike.
pub(crate) fn write_with(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let temp = path.with_file_name(format!(".{}.tmp", crate::unique_id()));
    let mut created = false;
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?;
        created = true;
        write(&mut file)?;
        file.sync_all()?;
        drop(file);
        publish_new(&temp, path)?;
        Ok(())
    })();
    if created {
        let _ = fs::remove_file(temp);
    }
    result
}
/// MoveFileW refuses an existing destination, atomically renames within a volume,
/// and works on FAT/exFAT. std::fs::rename replaces files on Windows too.
pub(crate) fn publish_new(temp: &Path, target: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileW(source: *const u16, target: *const u16) -> i32;
        }
        fn wide(path: &Path) -> Result<Vec<u16>> {
            // Extended Win32 paths do not normalize '/' or relative names.
            // Resolve lexical paths before adding the long-path prefix; do
            // not canonicalize the not-yet-published target or follow links.
            let path = std::path::absolute(path)?;
            let value = path
                .as_os_str()
                .encode_wide()
                .map(|v| if v == 47 { 92 } else { v })
                .collect::<Vec<_>>();
            let mut full = if value.starts_with(&[92, 92, 63, 92]) {
                Vec::new()
            } else if value.starts_with(&[92, 92]) {
                "\\\\?\\UNC\\".encode_utf16().collect()
            } else {
                "\\\\?\\".encode_utf16().collect()
            };
            full.extend(
                if value.starts_with(&[92, 92]) && !value.starts_with(&[92, 92, 63, 92]) {
                    &value[2..]
                } else {
                    &value
                },
            );
            full.push(0);
            Ok(full)
        }
        let source = wide(temp)?;
        let target = wide(target)?;
        // Both immutable, NUL-terminated buffers remain alive throughout this call.
        if unsafe { MoveFileW(source.as_ptr(), target.as_ptr()) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    #[cfg(not(windows))]
    fs::hard_link(temp, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_links_move_and_reject_tampered_or_escaping_images() {
        let root = std::env::temp_dir().join(format!("huaidj-art-{}", crate::unique_id()));
        fs::create_dir(&root).unwrap();
        let audio = root.join("测试.wav");
        fs::write(&audio, b"original audio").unwrap();
        let bytes = [137, 80, 78, 71, 13, 10, 26, 10, 1];
        let (picture, hash) = preserve(&root, &bytes).unwrap();
        let first = write_link(&audio, &picture, &hash).unwrap();
        assert_eq!(first, sha256(&audio).unwrap());
        assert_eq!(read_retained(&audio).unwrap().unwrap(), bytes);
        // Accept archived C# JSON formatting without changing its bytes.
        let link: Link = read_link(&link_path(&audio)).unwrap();
        let original = serde_json::to_string_pretty(&link)
            .unwrap()
            .replace("  ", "    ")
            .into_bytes();
        fs::write(link_path(&audio), &original).unwrap();
        assert_eq!(write_link(&audio, &picture, &hash).unwrap(), first);
        assert_eq!(fs::read(link_path(&audio)).unwrap(), original);
        let moved = root.with_extension("moved");
        fs::rename(&root, &moved).unwrap();
        let audio = moved.join("测试.wav");
        let picture = moved.join(picture.strip_prefix(&root).unwrap());
        assert_eq!(read_retained(&audio).unwrap().unwrap(), bytes);
        fs::write(&picture, b"tampered").unwrap();
        assert!(read_retained(&audio).is_err());
        assert!(preserve(&moved, &bytes).is_err());
        let mut link: Link = serde_json::from_slice(&original).unwrap();
        link.image_file = "../escape.png".into();
        fs::write(link_path(&audio), serde_json::to_vec(&link).unwrap()).unwrap();
        assert!(read_retained(&audio).is_err());
        fs::remove_dir_all(moved).unwrap();
    }
    #[test]
    fn publication_does_not_replace_existing_bytes() {
        let root = std::env::temp_dir().join(format!("huaidj-art-{}", crate::unique_id()));
        fs::create_dir(&root).unwrap();
        let p = root.join("existing");
        fs::write(&p, b"keep").unwrap();
        assert!(write_new(&p, b"replace").is_err());
        assert_eq!(fs::read(&p).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[cfg(windows)]
    fn long_unicode_paths_publish_without_overwrite() {
        let root = std::env::temp_dir().join(format!("huaidj-long-{}", crate::unique_id()));
        let directory = root.join("中".repeat(100)).join("文".repeat(100));
        fs::create_dir_all(&directory).unwrap();
        let target = directory.join("封面 😀.jpg");
        write_new(&target, b"original").unwrap();
        assert!(write_new(&target, b"replacement").is_err());
        assert_eq!(fs::read(&target).unwrap(), b"original");
        fs::remove_dir_all(root).unwrap();
    }
}
