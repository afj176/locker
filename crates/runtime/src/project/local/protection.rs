//! Standalone Linux volumes. Capture a stable file set, rejecting links,
//! special files, nested mounts, and files changed while being read.
use super::*;
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::{
    ffi::CString,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    time::UNIX_EPOCH,
};
use tempfile::NamedTempFile;
const LIMIT: u64 = 8 << 30;
const ARCHIVE_LIMIT: u64 = LIMIT + (128 << 20);
const MAX_ENTRIES: usize = 100_000;

fn sha(file: &mut File) -> Result<String> {
    file.rewind()?;
    let mut h = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0; 128 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    file.rewind()?;
    Ok(h.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn id(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn path_guard(path: &Path) -> Result<()> {
    let p = path
        .canonicalize()?
        .to_str()
        .context("Invalid volume path")?
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011")
        .replace('\n', "\\012");
    for line in fs::read_to_string("/proc/self/mountinfo")?.lines() {
        let mut words = line.split_whitespace().skip(3);
        for mount in words.by_ref().take(2) {
            ensure!(!Path::new(mount).starts_with(&p), "Volume contains a mount");
        }
    }
    Ok(())
}

#[derive(PartialEq, Eq, Hash)]
struct Stamp(u64, u64, i64, i64, u64, u32);
fn stamp(m: &fs::Metadata) -> Stamp {
    Stamp(
        m.dev(),
        m.ino(),
        m.ctime(),
        m.ctime_nsec(),
        m.len(),
        m.mode(),
    )
}
type Index = BTreeMap<PathBuf, Stamp>;

struct Walk<'a> {
    files: Index,
    bytes: u64,
    device: u64,
    archive: Option<&'a mut tar::Builder<GzEncoder<File>>>,
}
impl Walk<'_> {
    fn visit(&mut self, path: &Path, key: &Path, depth: usize) -> Result<()> {
        ensure!(
            self.files.len() < MAX_ENTRIES && depth < 96,
            "Too many entries or directory levels"
        );
        let stat = path.symlink_metadata()?;
        let dir = stat.is_dir();
        ensure!(
            stat.dev() == self.device && (dir || stat.is_file() && stat.nlink() == 1),
            "Only regular files and directories on one disk can be protected"
        );
        let mut f = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        ensure!(
            stamp(&stat) == stamp(&f.metadata()?),
            "File changed. Retry the backup."
        );
        self.files.insert(key.to_owned(), stamp(&stat));
        let n = if dir { 0 } else { stat.len() };
        ensure!(n <= LIMIT - self.bytes, "Standalone backup exceeds 8 GiB");
        self.bytes += n;
        if let Some(a) = self.archive.as_mut() {
            let mut head = tar::Header::new_gnu();
            head.set_size(n);
            head.set_mode(stat.mode() & 0o777);
            head.set_mtime(stat.mtime().max(0) as u64);
            head.set_entry_type(if dir {
                tar::EntryType::Directory
            } else {
                tar::EntryType::Regular
            });
            head.set_cksum();
            a.append_data(&mut head, key, (&mut f).take(n))?;
        }
        if dir {
            // Traverse through the open descriptor even if a live container
            // concurrently renames a directory or substitutes a symlink.
            let remaining = MAX_ENTRIES - self.files.len();
            let mut entries = fs::read_dir(format!("/proc/self/fd/{}", f.as_raw_fd()))?
                .take(remaining + 1)
                .collect::<io::Result<Vec<_>>>()?;
            ensure!(entries.len() <= remaining, "Too many entries");
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                self.visit(&e.path(), &key.join(e.file_name()), depth + 1)?;
            }
        }
        ensure!(
            stamp(&f.metadata()?) == stamp(&stat),
            "Volume changed during capture. Retry when writes pause."
        );
        Ok(())
    }
}
// The volume directory's ctime does not change on in-place edits. Bind a
// stopped restore to every file's identity, size, permissions and ctime.
fn revision(files: &Index) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    files.hash(&mut h);
    h.finish()
}
fn inspect(path: &Path, key: &Path) -> Result<Index> {
    let mut walk = Walk {
        files: Index::new(),
        bytes: 0,
        device: path.symlink_metadata()?.dev(),
        archive: None,
    };
    walk.visit(path, key, 0)?;
    Ok(walk.files)
}
fn capture(path: &Path, key: &Path, dir: &Path) -> Result<(NamedTempFile, String, u64)> {
    path_guard(path)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    let mut builder = tar::Builder::new(GzEncoder::new(temp.reopen()?, Compression::fast()));
    let device = path.symlink_metadata()?.dev();
    let mut before = Walk {
        files: Index::new(),
        bytes: 0,
        device,
        archive: Some(&mut builder),
    };
    before.visit(path, key, 0)?;
    ensure!(
        before.files == inspect(path, key)?,
        "Volume changed while copying. Try again when writes pause."
    );
    let version = revision(&before.files);
    builder.into_inner()?.finish()?.sync_all()?;
    ensure!(
        temp.as_file().metadata()?.len() <= ARCHIVE_LIMIT,
        "Archive too large"
    );
    let digest = sha(temp.as_file_mut())?;
    Ok((temp, digest, version))
}
fn save(dir: &Path, temp: NamedTempFile, digest: &str) -> Result<()> {
    temp.persist(dir.join(format!("{digest}.tgz")))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
fn unpack(mut file: File, expected: &str, key: &Path, dest: Option<&Path>) -> Result<()> {
    ensure!(
        id(expected) && sha(&mut file)? == expected,
        "Recovery point checksum mismatch"
    );
    let mut tar = tar::Archive::new(GzDecoder::new(file));
    let mut total = 0;
    let mut dirs = vec![];
    let mut seen = std::collections::BTreeSet::new();
    for item in tar.entries()? {
        let mut e = item?;
        let raw = e.path()?.into_owned();
        let rel = raw.strip_prefix(key).context("Wrong project or volume")?;
        let is_dir = e.header().entry_type().is_dir();
        ensure!(
            seen.len() < MAX_ENTRIES
                && seen.insert(rel.to_owned())
                && rel
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                && (is_dir || (e.header().entry_type().is_file() && !rel.as_os_str().is_empty())),
            "Unsafe recovery entry"
        );
        let size = e.size();
        ensure!(
            size <= LIMIT - total && (!is_dir || size == 0),
            "Invalid archive size"
        );
        total += size;
        if let Some(dest) = dest {
            let path = dest.join(rel);
            let mode = e.header().mode()? & 0o777;
            let time = UNIX_EPOCH
                .checked_add(Duration::from_secs(e.header().mtime()?))
                .context("Invalid timestamp")?;
            if is_dir {
                if !rel.as_os_str().is_empty() {
                    fs::create_dir(&path)?;
                }
                dirs.push((path, mode, time));
            } else {
                let mut out = File::create_new(path)?;
                ensure!(io::copy(&mut e, &mut out)? == size, "Truncated file");
                out.set_permissions(fs::Permissions::from_mode(mode))?;
                out.set_modified(time)?;
                out.sync_all()?;
            }
        } else {
            ensure!(
                io::copy(&mut e, &mut io::sink())? == size,
                "Truncated recovery point"
            );
        }
    }
    ensure!(seen.contains(Path::new("")), "Missing volume root");
    io::copy(&mut tar.into_inner(), &mut io::sink())?;
    for (path, mode, time) in dirs.into_iter().rev() {
        let f = File::open(path)?;
        f.set_modified(time)?;
        f.set_permissions(fs::Permissions::from_mode(mode))?;
        f.sync_all()?;
    }
    Ok(())
}

fn restore(
    path: &Path,
    key: &Path,
    dir: &Path,
    file: File,
    digest: &str,
    reviewed: u64,
) -> Result<String> {
    let pool = path.parent().context("Missing volume parent")?;
    let stage = tempfile::Builder::new()
        .prefix(".restore-")
        .tempdir_in(pool)?;
    unpack(file, digest, key, Some(stage.path()))?;
    let (old, point, actual) = capture(path, key, dir)?;
    ensure!(
        reviewed == actual,
        "Volume contents changed. Review again before restoring."
    );
    save(dir, old, &point)?;
    let from = CString::new(stage.path().as_os_str().as_bytes())?;
    let to = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: both C strings live for the call. Exchange has no fallback
    // through a missing destination, even if the machine loses power.
    if unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error()).context("Atomic restore unavailable");
    }
    File::open(pool)?.sync_all()?;
    Ok(point)
}

pub(super) fn run(
    root: &Path,
    project: &str,
    name: &str,
    action: &str,
    guard: &str,
    point: &str,
) -> Result<()> {
    ensure!(
        valid_name(project) && valid_name(name),
        "Invalid storage name"
    );
    let key = PathBuf::from(project).join(name);
    let pool = root.join("volumes");
    for p in [&pool, &pool.join(project), &pool.join(&key)] {
        directory(p, false)?;
    }
    let path = pool.join(&key);
    let mut dir = root.to_owned();
    for part in ["recovery", project, name] {
        dir.push(part);
        directory(&dir, true)?;
    }
    let _locks = if action == "restore" {
        Some(lock_project(root, project, name, false)?)
    } else {
        None
    };
    let current = identity(&path)?;
    let reviewed = guard
        .strip_prefix(&current)
        .and_then(|s| s.strip_prefix('-'))
        .and_then(|s| s.parse::<u64>().ok());
    ensure!(
        guard == current || reviewed.is_some() || guard == "none" && action == "list",
        "Volume changed. Refresh storage."
    );
    let mut response = json!({"version":1,"name":name,"project":project,"guard":current});
    match action {
        "list" => {
            let mut rows = vec![];
            for e in fs::read_dir(&dir)? {
                let e = e?;
                let Some(hash) = e
                    .file_name()
                    .to_str()
                    .and_then(|s| s.strip_suffix(".tgz"))
                    .filter(|s| id(s))
                    .map(str::to_owned)
                else {
                    continue;
                };
                if e.file_type()?.is_file() {
                    let m = e.metadata()?;
                    rows.push(json!({"id":hash,"bytes":m.len(),"time":m.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()}));
                }
            }
            rows.sort_by_key(|r| std::cmp::Reverse(r["time"].as_u64()));
            response["totalSnapshots"] = rows.len().into();
            rows.truncate(100);
            response["snapshots"] = rows.into();
            let locks = lock_project(root, project, name, false);
            response["active"] = locks.is_err().into();
            if locks.is_ok() {
                match inspect(&path, &key) {
                    Ok(index) => {
                        response["guard"] = format!("{current}-{}", revision(&index)).into()
                    }
                    Err(error) => {
                        response["blocked"] =
                            format!("Cannot save a safety snapshot. {error}").into()
                    }
                }
            }
        }
        "snapshot" => {
            let (temp, digest, _) = capture(&path, &key, &dir)?;
            save(&dir, temp, &digest)?;
            response["message"] = "Snapshot saved on the machine.".into();
        }
        "backup" if point == "none" => {
            let (temp, digest, _) = capture(&path, &key, &dir)?;
            let mut out = io::stdout().lock();
            writeln!(out, "{digest}")?;
            io::copy(&mut temp.reopen()?, &mut out)?;
            return Ok(());
        }
        "restore" | "verify" | "backup" => {
            let (file, digest) = if let Some(hash) = point.strip_prefix("b-").filter(|h| id(h)) {
                let mut temp = tempfile::tempfile_in(&dir)?;
                ensure!(
                    io::copy(&mut io::stdin().lock().take(ARCHIVE_LIMIT + 1), &mut temp)?
                        <= ARCHIVE_LIMIT,
                    "Oversized upload"
                );
                (temp, hash)
            } else {
                let hash = point
                    .strip_prefix("s-")
                    .filter(|h| id(h))
                    .context("Invalid snapshot")?;
                let file = File::options()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(dir.join(format!("{hash}.tgz")))?;
                ensure!(file.metadata()?.is_file(), "Invalid snapshot");
                (file, hash)
            };
            match action {
                "backup" => {
                    let mut out = io::stdout().lock();
                    writeln!(out, "{digest}")?;
                    io::copy(&mut &file, &mut out)?;
                    return Ok(());
                }
                "restore" => {
                    restore(
                        &path,
                        &key,
                        &dir,
                        file,
                        digest,
                        reviewed.context("Reopen the stopped volume before restoring")?,
                    )?;
                    response["message"]="Restored. The previous files were snapshotted. Deploy the project when ready.".into();
                }
                _ => {
                    unpack(file, digest, &key, None)?;
                    response["message"] = "Archive contents and checksum verified.".into();
                }
            }
        }
        _ => bail!("Unknown storage action"),
    }
    println!("{response}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_restore_protects_active_or_corrupt_targets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        volume(root, "demo", "db", None)?;
        let path = root.join("volumes/demo/db");
        fs::create_dir(path.join("folder"))?;
        let data = path.join("folder/data");
        fs::write(&data, b"original")?;
        let dir = root.join("recovery/demo/db");
        let guard = identity(&path)?;
        run(root, "demo", "db", "snapshot", &guard, "none")?;
        let p = fs::read_dir(dir)?.next().unwrap()?.path();
        let key = format!("s-{}", p.file_stem().unwrap().to_str().unwrap());
        let review = || -> Result<String> {
            Ok(format!(
                "{guard}-{}",
                revision(&inspect(&path, Path::new("demo/db"))?)
            ))
        };
        let stale = review()?;
        fs::write(&data, b"replacement")?;
        assert!(run(root, "demo", "db", "restore", &stale, &key).is_err());
        assert_eq!(fs::read(&data)?, b"replacement");
        let guard = review()?;
        let restore = || run(root, "demo", "db", "restore", &guard, &key);
        let owner = File::open(root.join("projects/demo/lock"))?;
        owner.lock()?;
        assert!(restore().is_err());
        drop(owner);
        let original = fs::read(&p)?;
        fs::write(&p, b"broken")?;
        assert!(restore().is_err());
        assert_eq!(fs::read(&data)?, b"replacement");
        fs::write(&p, original)?;
        restore()?;
        assert_eq!(fs::read(&data)?, b"original");
        assert!(restore().is_err());
        assert_eq!(fs::read_dir(root.join("recovery/demo/db"))?.count(), 2);
        std::os::unix::fs::symlink(&data, path.join("link"))?;
        assert!(capture(&path, Path::new("demo/db"), root).is_err());
        assert!(run(root, "..", "db", "list", "none", "none").is_err());
        Ok(())
    }
}
