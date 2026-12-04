//! cpio archives in the "new ASCII" format, as used for an initramfs.
//!
//! Unpacking never needs privileges: ownership, special bits and device
//! nodes are recorded in a manifest instead of being applied.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use crate::bail;
use crate::bytes::slice;
use crate::error::{Error, Result};

const HEADER_LEN: usize = 110;
const TRAILER: &str = "TRAILER!!!";

const S_IFMT: u32 = 0o170000;
const S_IFIFO: u32 = 0o010000;
const S_IFCHR: u32 = 0o020000;
const S_IFDIR: u32 = 0o040000;
const S_IFBLK: u32 = 0o060000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;
const S_IFSOCK: u32 = 0o140000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<'a> {
    pub name: String,
    pub ino: u32,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub nlink: u32,
    pub mtime: u32,
    pub dev: (u32, u32),
    pub rdev: (u32, u32),
    pub data: &'a [u8],
}

impl Entry<'_> {
    pub fn file_type(&self) -> char {
        match self.mode & S_IFMT {
            S_IFREG => 'f',
            S_IFDIR => 'd',
            S_IFLNK => 'l',
            S_IFCHR => 'c',
            S_IFBLK => 'b',
            S_IFIFO => 'p',
            S_IFSOCK => 's',
            _ => '?',
        }
    }
}

fn hex_field(header: &[u8], index: usize) -> Result<u32> {
    let raw = &header[6 + 8 * index..14 + 8 * index];
    let text = std::str::from_utf8(raw).map_err(|_| Error::new("non-ASCII cpio header field"))?;
    u32::from_str_radix(text, 16)
        .map_err(|_| Error::new(format!("invalid cpio header field '{text}'")))
}

/// Lists the entries of every archive concatenated in `archive`.
pub fn entries(archive: &[u8]) -> Result<Vec<Entry<'_>>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        // Archives may be chained, separated by zero padding.
        while archive.get(pos) == Some(&0) {
            pos += 1;
        }
        if pos >= archive.len() {
            return Ok(out);
        }
        let header = slice(archive, pos, HEADER_LEN)?;
        if &header[..6] != b"070701" && &header[..6] != b"070702" {
            bail!("invalid cpio magic at 0x{pos:x}");
        }
        let size = hex_field(header, 6)? as usize;
        let name_len = hex_field(header, 11)? as usize;
        let name_raw = slice(archive, pos + HEADER_LEN, name_len)?;
        let name = String::from_utf8_lossy(name_raw.strip_suffix(&[0]).unwrap_or(name_raw));
        let data_start = (pos + HEADER_LEN + name_len).next_multiple_of(4);
        let data = slice(archive, data_start, size)?;
        pos = (data_start + size).next_multiple_of(4);

        if name == TRAILER {
            continue;
        }
        out.push(Entry {
            name: name.into_owned(),
            ino: hex_field(header, 0)?,
            mode: hex_field(header, 1)?,
            uid: hex_field(header, 2)?,
            gid: hex_field(header, 3)?,
            nlink: hex_field(header, 4)?,
            mtime: hex_field(header, 5)?,
            dev: (hex_field(header, 7)?, hex_field(header, 8)?),
            rdev: (hex_field(header, 9)?, hex_field(header, 10)?),
            data,
        });
    }
}

/// Turns an archive member name into a path relative to the output
/// directory. Returns `None` for the root itself and for unsafe names.
fn relative_path(name: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for component in Path::new(name).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

/// True when a parent of `relative` is a symbolic link, which would let a
/// member be written outside of `root`.
fn crosses_symlink(root: &Path, relative: &Path) -> bool {
    let mut current = root.to_path_buf();
    let mut components: Vec<_> = relative.components().collect();
    components.pop();
    components.into_iter().any(|component| {
        current.push(component);
        fs::symlink_metadata(&current).is_ok_and(|m| m.file_type().is_symlink())
    })
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Unpacked {
    pub files: usize,
    pub directories: usize,
    pub symlinks: usize,
    /// Device nodes, FIFOs and sockets: listed in the manifest only.
    pub special: usize,
    /// Members left out because their name is unsafe.
    pub skipped: Vec<String>,
    /// One line per member: type, mode, uid, gid, size, device numbers, path
    /// and link target, separated by tabs.
    pub manifest: String,
}

/// Unpacks `archive` under `root`, which is created.
pub fn unpack(archive: &[u8], root: &Path) -> Result<Unpacked> {
    let members = entries(archive)?;
    fs::create_dir_all(root)?;

    // The content of a hard-linked file is only stored with one of its names.
    let mut linked: HashMap<(u32, u32, u32), &[u8]> = HashMap::new();
    for member in &members {
        if member.file_type() == 'f' && member.nlink > 1 && !member.data.is_empty() {
            linked.insert((member.dev.0, member.dev.1, member.ino), member.data);
        }
    }

    let mut result = Unpacked {
        manifest: String::from("# type\tmode\tuid\tgid\tsize\trdev\tpath\ttarget\n"),
        ..Unpacked::default()
    };
    let mut directory_modes = Vec::new();

    for member in &members {
        let kind = member.file_type();
        let Some(relative) = relative_path(&member.name) else {
            if !matches!(member.name.as_str(), "." | "./" | "/") {
                result.skipped.push(member.name.clone());
            }
            continue;
        };
        if crosses_symlink(root, &relative) {
            result.skipped.push(member.name.clone());
            continue;
        }
        let path = root.join(&relative);
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            result.skipped.push(member.name.clone());
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut data = member.data;
        let mut target = String::new();
        match kind {
            'd' => {
                fs::create_dir_all(&path)?;
                directory_modes.push((path, member.mode));
                result.directories += 1;
            }
            'f' => {
                if data.is_empty() && member.nlink > 1 {
                    let key = (member.dev.0, member.dev.1, member.ino);
                    data = linked.get(&key).copied().unwrap_or(data);
                }
                fs::write(&path, data)?;
                let mode = (member.mode & 0o777) | 0o600;
                fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
                result.files += 1;
            }
            'l' => {
                target = String::from_utf8_lossy(data).into_owned();
                std::os::unix::fs::symlink(&target, &path)?;
                result.symlinks += 1;
            }
            _ => result.special += 1,
        }
        let _ = writeln!(
            result.manifest,
            "{kind}\t{:04o}\t{}\t{}\t{}\t{},{}\t{}\t{target}",
            member.mode & 0o7777,
            member.uid,
            member.gid,
            data.len(),
            member.rdev.0,
            member.rdev.1,
            relative.display(),
        );
    }

    // Applied last so that read-only directories do not block their content.
    for (path, mode) in directory_modes.into_iter().rev() {
        fs::set_permissions(&path, fs::Permissions::from_mode((mode & 0o777) | 0o700))?;
    }
    Ok(result)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn member(name: &str, ino: u32, mode: u32, nlink: u32, data: &[u8]) -> Vec<u8> {
        let fields = [
            ino,
            mode,
            0,
            0,
            nlink,
            0,
            data.len() as u32,
            0,
            1,
            5,
            1,
            name.len() as u32 + 1,
            0,
        ];
        let mut out = b"070701".to_vec();
        for field in fields {
            out.extend_from_slice(format!("{field:08X}").as_bytes());
        }
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.resize(out.len().next_multiple_of(4), 0);
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
        out
    }

    pub(crate) fn sample() -> Vec<u8> {
        let mut archive = Vec::new();
        archive.extend(member(".", 1, S_IFDIR | 0o755, 2, b""));
        archive.extend(member("etc", 2, S_IFDIR | 0o555, 2, b""));
        archive.extend(member(
            "etc/passwd",
            3,
            S_IFREG | 0o644,
            1,
            b"root:x:0:0::/:/bin/sh\n",
        ));
        archive.extend(member("bin/tool", 4, S_IFREG | 0o4755, 2, b""));
        archive.extend(member("bin/alias", 4, S_IFREG | 0o4755, 2, b"binary"));
        archive.extend(member("sbin", 5, S_IFLNK | 0o777, 1, b"bin"));
        archive.extend(member("dev/console", 6, S_IFCHR | 0o600, 1, b""));
        archive.extend(member("../escape", 7, S_IFREG | 0o644, 1, b"no"));
        archive.extend(member("sbin/through-link", 8, S_IFREG | 0o644, 1, b"no"));
        archive.extend(member("sbin", 8, S_IFREG | 0o644, 1, b"no"));
        archive.extend(member(TRAILER, 0, 0, 1, b""));
        archive.resize(archive.len().next_multiple_of(512), 0);
        // A second, chained archive.
        archive.extend(member("late", 9, S_IFREG | 0o600, 1, b"second"));
        archive.extend(member(TRAILER, 0, 0, 1, b""));
        archive
    }

    #[test]
    fn lists_entries() {
        let archive = sample();
        let list = entries(&archive).unwrap();
        assert_eq!(list.len(), 11);
        assert_eq!(list[2].name, "etc/passwd");
        assert_eq!(list[2].file_type(), 'f');
        assert_eq!(list[6].rdev, (5, 1));
        assert_eq!(list[10].data, b"second");
        assert!(entries(b"not a cpio archive, but long enough to hold a header ................................................................").is_err());
    }

    #[test]
    fn unpacks_safely() {
        let root = std::env::temp_dir().join(format!("sfu-flash-cpio-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let done = unpack(&sample(), &root.join("rootfs")).unwrap();
        let out = root.join("rootfs");

        assert_eq!(
            (done.files, done.directories, done.symlinks, done.special),
            (4, 1, 1, 1)
        );
        assert_eq!(done.skipped, ["../escape", "sbin/through-link", "sbin"]);
        assert_eq!(
            fs::read(out.join("etc/passwd")).unwrap(),
            b"root:x:0:0::/:/bin/sh\n"
        );
        assert_eq!(fs::read(out.join("bin/tool")).unwrap(), b"binary");
        assert_eq!(fs::read(out.join("late")).unwrap(), b"second");
        assert_eq!(fs::read_link(out.join("sbin")).unwrap(), Path::new("bin"));
        assert!(!out.join("dev/console").exists());
        assert!(!root.join("escape").exists());
        assert!(!out.join("bin/through-link").exists());
        assert!(
            done.manifest
                .contains("f\t4755\t0\t0\t6\t5,1\tbin/tool\t\n")
        );
        assert!(
            done.manifest
                .contains("c\t0600\t0\t0\t0\t5,1\tdev/console\t\n")
        );
        assert!(done.manifest.contains("l\t0777\t0\t0\t3\t5,1\tsbin\tbin\n"));

        fs::remove_dir_all(&root).unwrap();
    }
}
