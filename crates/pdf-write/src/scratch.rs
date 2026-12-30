//! Copies of a document on their way elsewhere: shown on screen, handed to
//! `qpdf` or to the printer. They may be of a protected document, without its
//! protection, so nobody else may read them and nothing may stay behind.

use std::fs::File;
#[cfg(test)]
use std::io::Read;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

/// A file that goes away with this value.
///
/// On Linux it is only in memory: it is in no folder, and even if the program
/// is killed there is nothing left. (Under memory pressure the system may move
/// it to its swap, as with any memory.) Elsewhere it is in a folder of its own
/// that only the user can read.
pub struct Scratch {
    file: File,
    path: PathBuf,
    #[cfg(not(target_os = "linux"))]
    folder: PathBuf,
}

impl Scratch {
    #[cfg(target_os = "linux")]
    pub fn new() -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;

        let file = File::from(rustix::fs::memfd_create("openpdfreader", rustix::fs::MemfdFlags::CLOEXEC)?);
        // With the number of this process and not `self`: qpdf opens it too.
        let path = PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd()));
        Ok(Self { file, path })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn new() -> std::io::Result<Self> {
        static NUMBER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("openpdfreader-copy-{}-{number}", std::process::id()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&folder)?;
        let path = folder.join("copy.pdf");
        let file = File::options().read(true).write(true).create_new(true).open(&path).inspect_err(|_| {
            let _ = std::fs::remove_dir_all(&folder);
        })?;
        Ok(Self { file, path, folder })
    }

    /// For what can only be told the name of a file. It is good while this
    /// value lives.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Changes all it holds.
    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        let mut file = &self.file;
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(bytes)
    }

    #[cfg(test)]
    fn read(&self) -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut file = &self.file;
        file.rewind()?;
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// The file itself, at its start. It stays readable for whoever has it.
    pub fn into_file(self) -> std::io::Result<File> {
        let mut file = self.file.try_clone()?;
        file.rewind()?;
        Ok(file)
    }
}

#[cfg(not(target_os = "linux"))]
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.folder) {
            eprintln!("could not remove {}: {error}", self.folder.display());
        }
    }
}

/// A new version of a file, written beside it and put in its place at once
/// when it is whole. Until then nobody else can read it.
pub(crate) struct Replacement {
    path: PathBuf,
    target: PathBuf,
    /// Those the file will have: the ones of the file it replaces, or the usual.
    permissions: std::fs::Permissions,
}

impl Replacement {
    pub(crate) fn new(target: &Path) -> std::io::Result<Self> {
        let mut name = target.file_name().unwrap_or_default().to_owned();
        name.push(".openpdfreader.tmp");
        let path = target.with_file_name(name);
        // One that was left behind.
        let _ = std::fs::remove_file(&path);
        let usual = File::create_new(&path)?.metadata()?.permissions();
        let permissions = std::fs::metadata(target).map_or(usual, |metadata| metadata.permissions());
        let replacement = Self { path, target: target.to_path_buf(), permissions };
        #[cfg(unix)]
        std::fs::set_permissions(&replacement.path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        Ok(replacement)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn finish(self) -> std::io::Result<()> {
        // On the disk first: after a power cut there is the old one or the new.
        File::options().write(true).open(&self.path)?.sync_all()?;
        std::fs::set_permissions(&self.path, self.permissions.clone())?;
        std::fs::rename(&self.path, &self.target)
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        // After `finish` there is none with this name.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Which file a path leads to. One in memory has the number of an open file for a
/// name, which another test may get as soon as it is closed.
#[cfg(all(test, unix))]
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|file| (file.dev(), file.ino()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scratch_file_is_in_no_folder_and_can_be_opened_by_name() {
        let scratch = Scratch::new().unwrap();
        scratch.write(b"the first, longer").unwrap();
        scratch.write(b"second").unwrap();
        assert_eq!(std::fs::read(scratch.path()).unwrap(), b"second");
        assert_eq!(scratch.read().unwrap(), b"second");
        #[cfg(target_os = "linux")]
        assert!(!std::fs::read_link(scratch.path()).unwrap().exists());
        let path = scratch.path().to_path_buf();
        #[cfg(unix)]
        let identity = file_identity(&path);
        let mut file = scratch.into_file().unwrap();
        #[cfg(unix)]
        assert!(identity.is_some() && file_identity(&path) != identity);
        let mut left = String::new();
        file.read_to_string(&mut left).unwrap();
        assert_eq!(left, "second");
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_is_private_until_it_is_whole_and_goes_away_if_it_is_not() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("openpdfreader-replacement-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let target = folder.join("a.pdf");
        std::fs::write(&target, "old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();

        let replacement = Replacement::new(&target).unwrap();
        std::fs::write(replacement.path(), "half").unwrap();
        assert_eq!(mode(replacement.path()), 0o600);
        drop(replacement);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        assert_eq!(std::fs::read(&target).unwrap(), b"old");

        let replacement = Replacement::new(&target).unwrap();
        std::fs::write(replacement.path(), "new").unwrap();
        replacement.finish().unwrap();
        assert_eq!((std::fs::read(&target).unwrap().as_slice(), mode(&target)), (b"new".as_slice(), 0o640));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
