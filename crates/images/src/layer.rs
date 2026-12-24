//! Apply one OCI changeset in a private staging directory. Never use a path
//! supplied by an archive until every parent has been checked without following links.
use crate::{Descriptor, Digest, check_stream};
use anyhow::{Context, Result, bail, ensure};
use flate2::read::MultiGzDecoder;
use std::{
    ffi::OsStr,
    fs::{self, File, Permissions},
    io::{self, Read, Seek},
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
    path::{Component, Path, PathBuf},
};
use tar::Archive;

pub const MAX_EXPANDED: u64 = 4 * 1024 * 1024 * 1024;

pub fn apply(
    root: &Path,
    blob: &Path,
    desc: &Descriptor,
    diff: &Digest,
    remaining: &mut u64,
) -> Result<()> {
    let file = File::open(blob)?;
    let decoder: Box<dyn Read> = match desc.media_type.as_str() {
        "application/vnd.oci.image.layer.v1.tar+gzip"
        | "application/vnd.docker.image.rootfs.diff.tar.gzip" => {
            Box::new(MultiGzDecoder::new(file))
        }
        "application/vnd.oci.image.layer.v1.tar"
        | "application/vnd.docker.image.rootfs.diff.tar" => Box::new(file),
        other => bail!("unsupported layer media type {other}"),
    };
    let mut tar = tempfile::tempfile_in(root.parent().context("missing staging folder")?)?;
    *remaining -= check_stream(decoder, &mut tar, *remaining, diff)
        .context("checking uncompressed layer DiffID")?;
    unpack(root, &mut tar)
}

fn clean(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => bail!("unsafe archive path {path:?}"),
        }
    }
    ensure!(
        out.as_os_str().len() <= 4096 && out.components().count() <= 128,
        "overlong archive path"
    );
    Ok(out)
}

fn info(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// Only called on clean relative paths in an unpublished tree. A link can be a
// leaf (resolved by the kernel after pivot_root), never an extraction parent.
fn parents(root: &Path, rel: &Path, create: bool) -> Result<bool> {
    let mut current = root.to_path_buf();
    for part in rel.parent().unwrap_or(Path::new("")).iter() {
        current.push(part);
        match info(&current)? {
            Some(m) => ensure!(m.is_dir(), "non-directory archive parent {current:?}"),
            None if create => fs::create_dir(&current)?,
            None => return Ok(false),
        }
    }
    Ok(true)
}

fn remove(path: &Path) -> Result<()> {
    if let Some(m) = info(path)? {
        if m.is_dir() {
            fs::remove_dir_all(path)?
        } else {
            fs::remove_file(path)?
        }
    }
    Ok(())
}

fn whiteout(rel: &Path) -> Option<&[u8]> {
    rel.file_name()?.as_bytes().strip_prefix(b".wh.")
}

fn unpack(root: &Path, tar: &mut File) -> Result<()> {
    // Whiteouts only affect prior layers, regardless of their order in this tar.
    tar.rewind()?;
    for (i, item) in Archive::new(&mut *tar).entries()?.enumerate() {
        ensure!(i < 250_000, "too many layer entries");
        let entry = item?;
        let rel = clean(&entry.path()?)?;
        let Some(marker) = whiteout(&rel) else {
            continue;
        };
        ensure!(
            entry.header().entry_type().is_file() && entry.size() == 0,
            "invalid whiteout"
        );
        ensure!(!matches!(marker, b"" | b"." | b".."), "bad whiteout target");
        if !parents(root, &rel, false)? {
            continue;
        }
        let dir = root.join(rel.parent().unwrap());
        if marker == b".wh..opq" {
            for child in fs::read_dir(&dir)? {
                remove(&child?.path())?;
            }
        } else {
            remove(&dir.join(OsStr::from_bytes(marker)))?;
        }
    }

    tar.rewind()?;
    for item in Archive::new(tar).entries()? {
        let mut entry = item?;
        let rel = clean(&entry.path()?)?;
        let kind = entry.header().entry_type();
        if rel.as_os_str().is_empty() {
            ensure!(kind.is_dir(), "empty entry name");
            continue;
        }
        if whiteout(&rel).is_some() {
            continue;
        }
        parents(root, &rel, true)?;
        let path = root.join(&rel);
        if kind.is_dir() {
            if !info(&path)?.is_some_and(|m| m.is_dir()) {
                remove(&path)?;
                fs::create_dir(&path)?;
            }
            // The rootless image owner must be able to populate later layers.
            fs::set_permissions(
                &path,
                Permissions::from_mode((entry.header().mode()? & 0o777) | 0o700),
            )?;
            continue;
        }
        remove(&path)?;
        if kind.is_file() {
            let mut output = File::create_new(&path)?;
            let expected = entry.size();
            ensure!(
                io::copy(&mut entry, &mut output)? == expected,
                "truncated file {rel:?}"
            );
            output.set_permissions(Permissions::from_mode(
                (entry.header().mode()? & 0o777) | 0o400,
            ))?;
        } else if kind.is_symlink() {
            let target = entry.link_name()?.context("missing symlink target")?;
            symlink(target, &path)?;
        } else if kind.is_hard_link() {
            let target = clean(&entry.link_name()?.context("missing hardlink target")?)?;
            ensure!(
                parents(root, &target, false)?
                    && fs::symlink_metadata(root.join(&target))?.is_file(),
                "hardlink needs an existing regular file"
            );
            fs::hard_link(root.join(target), &path)?;
        } else {
            bail!("unsupported archive entry type for {rel:?}");
        }
    }
    Ok(())
}

pub fn prepare_mounts(root: &Path) -> Result<()> {
    for dir in ["dev", "tmp", "proc"] {
        let path = root.join(dir);
        match info(&path)? {
            Some(m) => ensure!(m.is_dir(), "unsafe mount directory {dir}"),
            None => fs::create_dir(path)?,
        }
    }
    for dev in ["null", "random", "urandom", "zero"] {
        let path = root.join("dev").join(dev);
        remove(&path)?;
        File::create_new(&path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tar::{Builder, EntryType, Header};
    fn archive(items: &[(&str, EntryType, &str)]) -> File {
        let mut builder = Builder::new(tempfile::tempfile().unwrap());
        for &(path, kind, data) in items {
            let mut h = Header::new_gnu();
            h.set_entry_type(kind);
            h.set_mode(0o6755);
            if !kind.is_file() {
                h.set_link_name(data).unwrap();
            }
            let content = if kind.is_file() { data.as_bytes() } else { &[] };
            h.set_size(content.len() as u64);
            h.set_cksum();
            builder.append_data(&mut h, path, content).unwrap();
        }
        builder.into_inner().unwrap()
    }
    #[test]
    fn verifies_decompressed_bytes_before_applying_and_bounds_expansion() {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("tree");
        fs::create_dir(&root).unwrap();
        let mut tar = archive(&[("hello", EntryType::Regular, "hi")]);
        tar.rewind().unwrap();
        let mut raw = Vec::new();
        tar.read_to_end(&mut raw).unwrap();
        let mut writer = GzEncoder::new(Vec::new(), Compression::fast());
        writer.write_all(&raw).unwrap();
        let blob = writer.finish().unwrap();
        let path = temp.path().join("layer");
        fs::write(&path, &blob).unwrap();
        let desc = Descriptor {
            digest: Digest::of(&blob),
            size: blob.len() as u64,
            media_type: "application/vnd.oci.image.layer.v1.tar+gzip".into(),
            platform: None,
        };
        let diff = Digest::of(&raw);
        let mut budget = raw.len() as u64;
        assert!(apply(&root, &path, &desc, &desc.digest, &mut budget).is_err());
        assert!(apply(&root, &path, &desc, &diff, &mut 10).is_err());
        assert!(!root.join("hello").exists());
        apply(&root, &path, &desc, &diff, &mut budget).unwrap();
        assert_eq!(budget, 0);
        assert_eq!(fs::read(root.join("hello")).unwrap(), b"hi");
    }
    #[test]
    fn preserves_same_layer_files_with_late_whiteouts() {
        use EntryType::Regular as F;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        unpack(
            root,
            &mut archive(&[("dir/old", F, "1"), ("remove", F, "2")]),
        )
        .unwrap();
        unpack(
            root,
            &mut archive(&[
                ("dir/new", F, "3"),
                ("dir/.wh..wh..opq", F, ""),
                (".wh.remove", F, ""),
            ]),
        )
        .unwrap();
        assert!(!root.join("dir/old").exists() && !root.join("remove").exists());
        assert_eq!(fs::read(root.join("dir/new")).unwrap(), b"3");
        assert_eq!(
            fs::metadata(root.join("dir/new"))
                .unwrap()
                .permissions()
                .mode()
                & 0o6000,
            0
        );
    }
    #[test]
    fn denies_escapes_and_unsafe_mounts() {
        use EntryType::*;
        for path in ["a/../evil", "/outside", "../../escape"] {
            assert!(clean(Path::new(path)).is_err())
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        fs::create_dir(&root).unwrap();
        fs::write(temp.path().join("keep"), "untouched").unwrap();
        unpack(&root, &mut archive(&[("dev", Symlink, "..")])).unwrap();
        for item in [
            ("dev/keep", Regular, "bad"),
            ("dev/.wh.keep", Regular, ""),
            ("bad", Link, "dev/keep"),
            (".wh...", Regular, ""),
        ] {
            assert!(unpack(&root, &mut archive(&[item])).is_err());
        }
        assert!(prepare_mounts(&root).is_err());
        assert_eq!(
            fs::read_to_string(temp.path().join("keep")).unwrap(),
            "untouched"
        );
    }
}
