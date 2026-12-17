//! Remember successful weight checks under the user's configuration, not a
//! path supplied via --model-dir. A cache miss always falls back to SHA-256.
use super::{Control, Entry, hash_file};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Check {
    Full,
    Load,
}

pub(super) fn valid(
    entry: &Entry,
    path: &Path,
    stamp: &Path,
    control: &Control,
    check: Check,
) -> Result<bool> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        // Prevent a writer or a replacement from racing the hash on this handle.
        options.share_mode(FILE_SHARE_READ);
    }
    let mut file = options.open(path)?;
    let before = fingerprint(&file, path, entry);
    if check == Check::Load
        && let Some(key) = before
        && stamp
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == 32)
        && fs::read(stamp).is_ok_and(|bytes| bytes == key)
    {
        return Ok(true);
    }
    let matches = hash_file(&mut file, control)? == entry.sha256;
    if let Some(key) = before {
        if !matches || fingerprint(&file, path, entry) != Some(key) {
            // An explicit verification can discover damage even if the
            // filesystem metadata did not change. Do not reuse that stamp.
            let _ = fs::remove_file(stamp);
            return Ok(false);
        }
        let _ = save(stamp, &key);
    }
    Ok(matches)
}

fn save(stamp: &Path, key: &[u8]) -> io::Result<()> {
    let dir = stamp.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(key)?;
    temp.persist(stamp)?;
    Ok(())
}

fn fingerprint(file: &File, path: &Path, entry: &Entry) -> Option<[u8; 32]> {
    let mut h = Sha256::new();
    h.update(entry.sha256.as_bytes());
    h.update(file.metadata().ok()?.len().to_le_bytes());
    identity(file, &mut h)?;
    h.update(path.as_os_str().as_encoded_bytes());
    Some(h.finalize().into())
}

#[cfg(windows)]
fn identity(file: &File, h: &mut Sha256) -> Option<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_ID_INFO, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut id = FILE_ID_INFO::default();
    let mut times = FILE_BASIC_INFO::default();
    // SAFETY: file owns the live handle and both output buffers have exactly
    // the type and size required for their information classes.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        ) != 0
            && GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&raw mut times).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ) != 0
    };
    if !ok || id.FileId.Identifier == [0; 16] || times.ChangeTime == 0 {
        return None;
    }
    h.update(id.VolumeSerialNumber.to_le_bytes());
    h.update(id.FileId.Identifier);
    h.update(times.LastWriteTime.to_le_bytes());
    h.update(times.ChangeTime.to_le_bytes());
    Some(())
}

#[cfg(unix)]
fn identity(file: &File, h: &mut Sha256) -> Option<()> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata().ok()?;
    h.update(m.dev().to_le_bytes());
    h.update(m.ino().to_le_bytes());
    h.update(m.mtime().to_le_bytes());
    h.update(m.mtime_nsec().to_le_bytes());
    h.update(m.ctime().to_le_bytes());
    h.update(m.ctime_nsec().to_le_bytes());
    Some(())
}

#[cfg(not(any(windows, unix)))]
fn identity(_: &File, _: &mut Sha256) -> Option<()> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Entry {
        Entry {
            name: "model.gguf".into(),
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            path: String::new(),
        }
    }

    #[test]
    fn load_checks_new_pins_and_replacements_with_the_same_size_and_time() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut entry = model();
        let path = dir.path().join(&entry.name);
        let stamp = dir.path().join("cache").join("stamp");
        let control = Control::default();
        fs::write(&path, b"abc")?;
        assert!(valid(&entry, &path, &stamp, &control, Check::Load)?);
        assert!(valid(&entry, &path, &stamp, &control, Check::Load)?);
        entry.sha256 = "0".repeat(64);
        assert!(!valid(&entry, &path, &stamp, &control, Check::Load)?);
        let entry = model();
        assert!(valid(&entry, &path, &stamp, &control, Check::Full)?);
        let time = path.metadata()?.modified()?;
        fs::rename(&path, dir.path().join("old"))?;
        fs::write(&path, b"bad")?;
        File::options()
            .write(true)
            .open(&path)?
            .set_modified(time)?;
        assert!(!valid(&entry, &path, &stamp, &control, Check::Load)?);
        Ok(())
    }

    #[test]
    fn invalid_cache_falls_back_to_hashing_and_in_place_changes_are_rechecked() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let entry = model();
        let path = dir.path().join(&entry.name);
        let stamp = dir.path().join("stamp");
        let control = Control::default();
        fs::write(&path, b"abc")?;
        fs::write(&stamp, b"incomplete")?;
        assert!(valid(&entry, &path, &stamp, &control, Check::Load)?);
        let old_time = path.metadata()?.modified()?;
        fs::write(&path, b"xyz")?;
        File::options()
            .write(true)
            .open(&path)?
            .set_modified(old_time + std::time::Duration::from_secs(5))?;
        assert!(!valid(&entry, &path, &stamp, &control, Check::Load)?);
        Ok(())
    }

    #[test]
    fn full_verification_never_trusts_a_matching_stamp() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let entry = model();
        let path = dir.path().join(&entry.name);
        let stamp = dir.path().join("stamp");
        fs::write(&path, b"bad")?;
        if let Some(key) = fingerprint(&File::open(&path)?, &path, &entry) {
            save(&stamp, &key)?;
        }
        let control = Control::default();
        assert!(!valid(&entry, &path, &stamp, &control, Check::Full)?);
        assert!(!stamp.exists());
        assert!(!valid(&entry, &path, &stamp, &control, Check::Load)?);
        Ok(())
    }
}
