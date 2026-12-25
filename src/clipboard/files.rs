//! Copied files. The clipboard only contains their paths, which mean nothing on
//! other devices. So their contents are sent, and stored in a folder there.

use std::{
    env,
    ffi::OsStr,
    fs::{self, DirBuilder, File, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

use lan_mouse_proto::ClipboardKind;
use thiserror::Error;

const MAX_SIZE: usize = ClipboardKind::Files.max_size();
const MAX_COUNT: usize = 1000;
/// length of the name: u16, size: u32
const HEADER_SIZE: usize = 6;

/// None of these include the names of files, so they can be logged.
#[derive(Debug, Error)]
pub(super) enum FilesError {
    #[error("could not access the files: {0}")]
    Io(#[from] io::Error),
    #[error("only files can be shared, but no folders")]
    NotAFile,
    #[error("the files are larger than {MAX_SIZE} bytes")]
    TooLarge,
    #[error("there are more than {MAX_COUNT} files")]
    TooMany,
    #[error("the received files are invalid")]
    Invalid,
}

/// Identifies the current version of these files, without reading them. Fails
/// if they can't be shared.
pub(super) fn fingerprint(paths: &[PathBuf]) -> Result<u64, FilesError> {
    if paths.len() > MAX_COUNT {
        return Err(FilesError::TooMany);
    }
    let mut hasher = DefaultHasher::new();
    let mut size = 0;
    for path in paths {
        let file = fs::metadata(path)?;
        // reading others, e.g. pipes, may never end
        if !file.is_file() {
            return Err(FilesError::NotAFile);
        }
        size += (HEADER_SIZE + name(path).len()) as u64 + file.len();
        // not the path, as the system may return it in another form than it was written
        (file.dev(), file.ino(), file.len()).hash(&mut hasher);
        (file.mtime(), file.mtime_nsec()).hash(&mut hasher);
    }
    if size > MAX_SIZE as u64 {
        return Err(FilesError::TooLarge);
    }
    Ok(hasher.finish())
}

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Reads the files into a single message.
pub(super) fn pack(paths: &[PathBuf]) -> Result<Vec<u8>, FilesError> {
    // they could have changed in the meantime
    fingerprint(paths)?;
    let mut message = vec![];
    for path in paths {
        let name = name(path);
        let name_len = u16::try_from(name.len()).map_err(|_| FilesError::Invalid)?;
        message.extend(name_len.to_be_bytes());
        let size_at = message.len();
        message.extend([0; 4]);
        message.extend(name.as_bytes());

        let start = message.len();
        let remaining = MAX_SIZE.saturating_sub(start) as u64;
        // one more byte to notice if it is too large
        File::open(path)?
            .take(remaining + 1)
            .read_to_end(&mut message)?;
        if message.len() > MAX_SIZE {
            return Err(FilesError::TooLarge);
        }
        let size = (message.len() - start) as u32;
        message[size_at..size_at + 4].copy_from_slice(&size.to_be_bytes());
    }
    Ok(message)
}

/// Stores the files in a new folder in `dir` and returns their paths. Those that
/// were received before the last time are deleted, as they are no longer in the
/// clipboard. The last ones are kept, as they could still be pasted right now.
pub(super) fn unpack(message: &[u8], dir: &Path) -> Result<Vec<PathBuf>, FilesError> {
    let files = parse(message).ok_or(FilesError::Invalid)?;
    // only this user can access them
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;

    let received = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u64>().ok())
        .collect::<Vec<_>>();
    let last = received.iter().copied().max().unwrap_or_default();
    for old in received.into_iter().filter(|&n| n != last) {
        if let Err(e) = fs::remove_dir_all(dir.join(old.to_string())) {
            log::warn!("could not delete files that were received before: {e}");
        }
    }

    let dir = dir.join((last + 1).to_string());
    DirBuilder::new().mode(0o700).create(&dir)?;
    let paths = files
        .into_iter()
        .map(|(name, data)| {
            let (mut file, path) = create(&dir, name)?;
            file.write_all(data)?;
            Ok(path)
        })
        .collect::<io::Result<_>>();
    if paths.is_err() {
        // e.g. because the disk is full
        let _ = fs::remove_dir_all(&dir);
    }
    Ok(paths?)
}

/// returns the names and contents, `None` if anything is invalid
fn parse(mut message: &[u8]) -> Option<Vec<(&str, &[u8])>> {
    let mut files = vec![];
    while !message.is_empty() {
        let (name_len, rest) = message.split_first_chunk()?;
        let (size, rest) = rest.split_first_chunk()?;
        let (name, rest) = rest.split_at_checked(u16::from_be_bytes(*name_len).into())?;
        let (data, rest) = rest.split_at_checked(u32::from_be_bytes(*size) as usize)?;
        let name = str::from_utf8(name).ok()?;
        // must not lead to another folder
        if Path::new(name).file_name() != Some(OsStr::new(name)) || files.len() == MAX_COUNT {
            return None;
        }
        files.push((name, data));
        message = rest;
    }
    (!files.is_empty()).then_some(files)
}

/// Uses another name if it exists, as files can be copied from different folders.
fn create(dir: &Path, name: &str) -> io::Result<(File, PathBuf)> {
    let mut path = dir.join(name);
    let mut number = 2;
    loop {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let (stem, extension) = match name.rfind('.') {
                    Some(i) if i > 0 => name.split_at(i),
                    _ => (name, ""),
                };
                path = dir.join(format!("{stem} ({number}){extension}"));
                number += 1;
            }
            result => return Ok((result?, path)),
        }
    }
}

/// Not in the folder for temporary files, as that is often in memory.
pub(super) fn default_dir() -> Result<PathBuf, FilesError> {
    let xdg = env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    let cache = match xdg.filter(|dir| dir.is_absolute() && cfg!(not(target_os = "macos"))) {
        Some(dir) => dir,
        None => {
            let home = env::var_os("HOME").ok_or(io::Error::from(io::ErrorKind::NotFound))?;
            let caches = if cfg!(target_os = "macos") {
                "Library/Caches"
            } else {
                ".cache"
            };
            PathBuf::from(home).join(caches)
        }
    };
    Ok(cache.join("lan-mouse").join("clipboard"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    fn message(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut message = vec![];
        for (name, data) in files {
            message.extend((name.len() as u16).to_be_bytes());
            message.extend((data.len() as u32).to_be_bytes());
            message.extend(name.as_bytes());
            message.extend(*data);
        }
        message
    }

    #[test]
    fn files_are_the_same_afterwards() {
        let (from, to) = (tempdir().unwrap(), tempdir().unwrap());
        let files: [(&str, &[u8]); 4] = [
            ("a.jpg", &[0xff, 0xd8, 0]),
            ("empty", b""),
            (".hidden", b"x"),
            ("ünï 🖱\n%20.txt", b"text"),
        ];
        let paths: Vec<_> = files.iter().map(|(n, _)| from.path().join(n)).collect();
        for (path, (_, data)) in paths.iter().zip(files) {
            fs::write(path, data).unwrap();
        }
        let dir = to.path().join("new");
        let received = unpack(&pack(&paths).unwrap(), &dir).unwrap();
        assert_eq!(received.len(), files.len());
        for (path, (name, data)) in received.iter().zip(files) {
            assert_eq!(path.file_name(), Some(OsStr::new(name)));
            assert_eq!(fs::read(path).unwrap(), data);
        }
        // only this user can access them
        for dir in [&dir, received[0].parent().unwrap()] {
            let mode = fs::metadata(dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn files_with_the_same_name_are_kept() {
        let dir = tempdir().unwrap();
        let message = message(&[("a.txt", b"1"), ("a.txt", b"2"), (".b", b"3"), (".b", b"4")]);
        let paths = unpack(&message, dir.path()).unwrap();
        let names: Vec<_> = paths.iter().map(|p| name(p)).collect();
        assert_eq!(names, ["a.txt", "a (2).txt", ".b", ".b (2)"]);
        assert_eq!(fs::read(&paths[1]).unwrap(), b"2");
    }

    #[test]
    fn invalid_messages_create_nothing() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("received");
        for name in ["", ".", "..", "../a", "/etc/a", "a/b", "a/", "./a"] {
            let message = message(&[("valid", b""), (name, b"")]);
            assert!(unpack(&message, &target).is_err(), "{name}");
        }
        let valid = message(&[("a", b"data")]);
        for len in 0..valid.len() {
            assert!(unpack(&valid[..len], &target).is_err());
        }
        let too_many = message(&vec![("a", &b""[..]); MAX_COUNT + 1]);
        assert!(unpack(&too_many, &target).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        // fails while creating them
        let too_long = "a".repeat(300);
        assert!(unpack(&message(&[("a", b""), (&too_long, b"")]), &target).is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    }

    #[test]
    fn only_the_last_files_are_kept() {
        let dir = tempdir().unwrap();
        // not created by this
        fs::write(dir.path().join("other"), "").unwrap();
        let paths: Vec<_> = (0..4)
            .map(|_| {
                unpack(&message(&[("a", b"")]), dir.path())
                    .unwrap()
                    .remove(0)
            })
            .collect();
        let exist: Vec<_> = paths.iter().map(|p| p.exists()).collect();
        assert_eq!(exist, [false, false, true, true]);
        assert!(dir.path().join("other").exists());
    }

    #[test]
    fn only_files_up_to_the_limit_are_shared() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a");
        let paths = [path.clone()];
        assert!(matches!(fingerprint(&paths), Err(FilesError::Io(_))));
        assert!(matches!(
            fingerprint(&[dir.path().into()]),
            Err(FilesError::NotAFile)
        ));
        assert!(matches!(
            fingerprint(&["/dev/zero".into()]),
            Err(FilesError::NotAFile)
        ));
        // does not use any space on the disk
        let max = (MAX_SIZE - HEADER_SIZE - 1) as u64;
        File::create(&path).unwrap().set_len(max).unwrap();
        assert_eq!(pack(&paths).unwrap().len(), MAX_SIZE);
        File::create(&path).unwrap().set_len(max + 1).unwrap();
        assert!(matches!(pack(&paths), Err(FilesError::TooLarge)));
        assert!(matches!(
            fingerprint(&vec![path; MAX_COUNT + 1]),
            Err(FilesError::TooMany)
        ));
    }

    #[test]
    fn changes_of_files_are_noticed() {
        let dir = tempdir().unwrap();
        let paths = [dir.path().join("a")];
        fs::write(&paths[0], "1").unwrap();
        let before = fingerprint(&paths).unwrap();
        assert_eq!(fingerprint(&paths).unwrap(), before);
        fs::write(&paths[0], "12").unwrap();
        assert_ne!(fingerprint(&paths).unwrap(), before);
    }
}
