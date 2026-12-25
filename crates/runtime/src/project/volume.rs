//! Small single-writer filesystems for native leases. Each edit is
//! acknowledged by the replicated state machine before replying to Linux.
mod pages;
use super::STOP;
use anyhow::{Context, Result, ensure};
use fuser::*;
use locker_core::storage::{Answer, Edit, Fault, MAX_FILES, MAX_FRAME, Mutation, Tree};
use std::{
    ffi::{CString, OsStr},
    fs,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    sync::atomic::Ordering,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const DIRECT: FopenFlags = FopenFlags::FOPEN_DIRECT_IO; // FOPEN_DIRECT_IO: no dirty file pages outside the quorum
const TTL: Duration = Duration::ZERO;
type FsResult<T> = std::result::Result<T, i32>;

pub(super) struct Mount {
    path: CString,
    pool: std::path::PathBuf,
    _session: BackgroundSession,
}
impl Drop for Mount {
    fn drop(&mut self) {
        // SAFETY: a live C string naming our own private mount.
        unsafe {
            libc::umount2(self.path.as_ptr(), libc::MNT_DETACH);
        }
        let _ = fs::remove_dir(OsStr::new(self.path.to_str().unwrap_or_default()));
        let _ = fs::remove_dir(&self.pool);
    }
}
fn exchange(link: &mut UnixStream, edit: impl serde::Serialize) -> Result<Answer> {
    let data = serde_json::to_vec(&edit)?;
    request(link, &data)
}
fn request(link: &mut UnixStream, data: &[u8]) -> Result<Answer> {
    link.write_all(&(data.len() as u32).to_be_bytes())?;
    link.write_all(data)?;
    let mut len = [0; 4];
    link.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    ensure!(len <= MAX_FRAME, "oversized volume reply");
    let mut buf = vec![0; len];
    link.read_exact(&mut buf)?;
    Ok(serde_json::from_slice(&buf)?)
}
pub(super) fn attach(project: &str, volume: &str) -> Result<Mount> {
    let path = std::env::var_os("LOCKER_VOLUME_SOCKET").context("missing volume link")?;
    let mut link = UnixStream::connect(path)?;
    link.set_read_timeout(Some(Duration::from_secs(12)))?;
    link.set_write_timeout(Some(Duration::from_secs(8)))?;
    let Answer::Mounted { tree, limit, batch } = exchange(&mut link, Option::<Mutation>::None)?
    else {
        anyhow::bail!("volume ownership denied");
    };
    let volumes = locker_images::cache_root()?
        .parent()
        .unwrap()
        .join("volumes");
    fs::create_dir_all(&volumes)?;
    ensure!(
        volumes.symlink_metadata()?.is_dir(),
        "unsafe volume directory"
    );
    let pool = volumes.join(project);
    fs::create_dir(&pool)?;
    let target = pool.join(volume);
    fs::create_dir(&target)?;
    let path = CString::new(target.as_os_str().as_encoded_bytes())?;
    let fuse = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/fuse")
        .context("native storage requires access to /dev/fuse")?;
    let opts = CString::new(format!(
        "fd={},rootmode=40000,user_id=1000,group_id=1000,default_permissions",
        fuse.as_raw_fd()
    ))?;
    // SAFETY: Supervisor::new already created this lease's user namespace.
    // The mount is private to the current thread and its future children.
    // Both strings and the device descriptor remain valid across mount.
    unsafe {
        if libc::unshare(libc::CLONE_NEWNS) != 0
            || libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            ) != 0
        {
            return Err(std::io::Error::last_os_error()).context("private storage namespace");
        }
        if libc::mount(
            c"locker".as_ptr(),
            path.as_ptr(),
            c"fuse".as_ptr(),
            libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
            opts.as_ptr().cast(),
        ) != 0
        {
            return Err(std::io::Error::last_os_error()).context("mounting replicated volume");
        }
    }
    let session = Session::from_fd(
        Driver(std::sync::Mutex::new(Volume {
            link,
            tree,
            limit,
            batch,
            cache: pages::Pages::default(),
        })),
        fuse.into(),
        SessionACL::Owner,
        Config::default(),
    )?
    .spawn()?;
    Ok(Mount {
        path,
        pool,
        _session: session,
    })
}
struct Volume {
    link: UnixStream,
    tree: Tree,
    batch: u32,
    cache: pages::Pages,
    limit: usize,
}
fn kind(dir: bool) -> FileType {
    if dir {
        FileType::Directory
    } else {
        FileType::RegularFile
    }
}
fn errno(e: Fault) -> i32 {
    match e {
        Fault::Invalid => libc::EINVAL,
        Fault::Missing => libc::ENOENT,
        Fault::NotDir => libc::ENOTDIR,
        Fault::IsDir => libc::EISDIR,
        Fault::Exists => libc::EEXIST,
        Fault::NotEmpty => libc::ENOTEMPTY,
        Fault::Full => libc::ENOSPC,
        Fault::Stale => libc::ESTALE,
    }
}
fn name_str(name: &OsStr) -> FsResult<&str> {
    name.to_str().ok_or(libc::EINVAL)
}
impl Volume {
    fn edit(&mut self, edit: Edit) -> FsResult<()> {
        let mut m = Mutation {
            version: self.tree.version,
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            edit,
        };
        self.tree.check(&m, self.limit).map_err(errno)?;
        let mut frame = Vec::new();
        let reply = if m.append_write(&mut frame) {
            request(&mut self.link, &frame)
        } else {
            exchange(&mut self.link, Some(&m))
        };
        if !matches!(reply, Ok(Answer::Saved)) {
            // An ambiguous reply must never be retried against a stale mirror.
            STOP.store(true, Ordering::Relaxed);
            return Err(libc::EIO);
        }
        // Acknowledgement is the only point where a write becomes readable.
        match &m.edit {
            Edit::Write { ino, offset, data } => self.cache.update(*ino, *offset as usize, data),
            Edit::Set {
                ino, size: Some(_), ..
            }
            | Edit::Remove { ino } => self.cache.forget(*ino),
            _ => {}
        }
        if let Edit::Write { ino, offset, data } = &m.edit {
            let size = (offset + data.len() as u64).max(self.tree.files[ino].length);
            m.edit = Edit::Set {
                ino: *ino,
                size: Some(size),
                mode: None,
            };
        }
        self.tree.apply(m, self.limit).map_err(errno)
    }
    fn find(&self, parent: u64, name: &OsStr) -> FsResult<u64> {
        self.tree.child(parent, name_str(name)?).ok_or(libc::ENOENT)
    }
    fn attr(&self, ino: u64) -> FsResult<FileAttr> {
        let f = self.tree.files.get(&ino).ok_or(libc::ENOENT)?;
        let size = f.length;
        let time = UNIX_EPOCH
            .checked_add(Duration::from_secs(f.modified))
            .unwrap_or(UNIX_EPOCH);
        Ok(FileAttr {
            ino: INodeNo(ino),
            size,
            blocks: size.div_ceil(512),
            atime: time,
            mtime: time,
            ctime: time,
            crtime: time,
            kind: kind(f.dir),
            perm: f.mode,
            nlink: if f.dir { 2 } else { 1 },
            uid: 1000,
            gid: 1000,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        })
    }
    fn add(&mut self, parent: u64, name: &OsStr, mode: u32, dir: bool) -> FsResult<FileAttr> {
        let ino = self.tree.next;
        self.edit(Edit::Create {
            parent,
            name: name_str(name)?.into(),
            mode: mode as u16,
            dir,
        })?;
        self.attr(ino)
    }
    fn remove(&mut self, parent: u64, name: &OsStr, dir: bool) -> FsResult<()> {
        let ino = self.find(parent, name)?;
        if self.tree.files[&ino].dir != dir {
            return Err(if dir { libc::ENOTDIR } else { libc::EISDIR });
        }
        self.edit(Edit::Remove { ino })
    }
}
macro_rules! attempt {
    ($reply:ident,$op:expr) => {
        match $op {
            Ok(value) => value,
            Err(code) => {
                $reply.error(Errno::from_i32(code));
                return;
            }
        }
    };
}
struct Driver(std::sync::Mutex<Volume>);
impl Filesystem for Driver {
    fn init(&mut self, _: &Request, config: &mut KernelConfig) -> std::io::Result<()> {
        let batch = self.0.lock().unwrap().batch;
        if let Err(max) = config.set_max_write(batch) {
            config
                .set_max_write(max)
                .map_err(|_| std::io::Error::other("unsupported FUSE batch size"))?;
        }
        Ok(())
    }
    fn lookup(&self, _: &Request, INodeNo(parent): INodeNo, name: &OsStr, reply: ReplyEntry) {
        let v = self.0.lock().unwrap();
        let attr = attempt!(reply, v.find(parent, name).and_then(|i| v.attr(i)));
        reply.entry(&TTL, &attr, Generation(0));
    }
    fn getattr(&self, _: &Request, INodeNo(ino): INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        let v = self.0.lock().unwrap();
        let attr = attempt!(reply, v.attr(ino));
        reply.attr(&TTL, &attr);
    }
    fn setattr(
        &self,
        _: &Request,
        INodeNo(ino): INodeNo,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
        size: Option<u64>,
        _: Option<TimeOrNow>,
        _: Option<TimeOrNow>,
        _: Option<SystemTime>,
        _: Option<FileHandle>,
        _: Option<SystemTime>,
        _: Option<SystemTime>,
        _: Option<SystemTime>,
        _: Option<BsdFileFlags>,
        reply: ReplyAttr,
    ) {
        let mut v = self.0.lock().unwrap();
        if uid.is_some_and(|v| v != 1000) || gid.is_some_and(|v| v != 1000) {
            return reply.error(Errno::EPERM);
        }
        attempt!(
            reply,
            v.edit(Edit::Set {
                ino,
                size,
                mode: mode.map(|m| m as u16)
            })
        );
        let attr = attempt!(reply, v.attr(ino));
        reply.attr(&TTL, &attr);
    }
    fn mkdir(
        &self,
        _: &Request,
        INodeNo(p): INodeNo,
        n: &OsStr,
        m: u32,
        _: u32,
        reply: ReplyEntry,
    ) {
        let mut v = self.0.lock().unwrap();
        let attr = attempt!(reply, v.add(p, n, m, true));
        reply.entry(&TTL, &attr, Generation(0));
    }
    fn create(
        &self,
        _: &Request,
        INodeNo(p): INodeNo,
        n: &OsStr,
        m: u32,
        _: u32,
        _: i32,
        reply: ReplyCreate,
    ) {
        let mut v = self.0.lock().unwrap();
        let attr = attempt!(reply, v.add(p, n, m, false));
        reply.created(&TTL, &attr, Generation(0), FileHandle(attr.ino.0), DIRECT);
    }
    fn unlink(&self, _: &Request, INodeNo(p): INodeNo, n: &OsStr, reply: ReplyEmpty) {
        let mut v = self.0.lock().unwrap();
        attempt!(reply, v.remove(p, n, false));
        reply.ok();
    }
    fn rmdir(&self, _: &Request, INodeNo(p): INodeNo, n: &OsStr, reply: ReplyEmpty) {
        let mut v = self.0.lock().unwrap();
        attempt!(reply, v.remove(p, n, true));
        reply.ok();
    }
    fn rename(
        &self,
        _: &Request,
        INodeNo(p): INodeNo,
        n: &OsStr,
        INodeNo(parent): INodeNo,
        new: &OsStr,
        flags: RenameFlags,
        reply: ReplyEmpty,
    ) {
        let mut v = self.0.lock().unwrap();
        let flags = flags.bits();
        let ino = attempt!(reply, v.find(p, n));
        let name = attempt!(reply, name_str(new)).to_owned();
        if flags == 1 && v.tree.child(parent, &name).is_some() {
            return reply.error(Errno::EEXIST);
        }
        if flags > 1 {
            return reply.error(Errno::EINVAL);
        }
        attempt!(reply, v.edit(Edit::Rename { ino, parent, name }));
        reply.ok();
    }
    fn open(&self, _: &Request, INodeNo(ino): INodeNo, _: OpenFlags, reply: ReplyOpen) {
        reply.opened(FileHandle(ino), DIRECT);
    }
    fn read(
        &self,
        _: &Request,
        INodeNo(ino): INodeNo,
        _: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let mut v = self.0.lock().unwrap();
        if STOP.load(Ordering::Relaxed) || size as usize > locker_core::storage::CHUNK {
            return reply.error(Errno::EIO);
        }
        let Some(f) = v.tree.files.get(&ino) else {
            return reply.error(Errno::ENOENT);
        };
        let left = f.size().saturating_sub(offset as usize);
        let len = left.min(size as usize);
        if let Some(data) = v.cache.get(ino, offset as usize, len) {
            return reply.data(&data);
        }
        // Amortize socket and digest checks for sequential small reads.
        let req = locker_core::storage::Fetch {
            ino,
            offset,
            size: left.min(len.max(32 * 1024)) as u32,
            version: v.tree.version,
        };
        match exchange(&mut v.link, req) {
            Ok(Answer::Bytes(data)) if data.len() >= len => {
                v.cache.update(ino, offset as usize, &data);
                reply.data(&data[..len])
            }
            _ => reply.error(Errno::EIO),
        }
    }
    fn write(
        &self,
        _: &Request,
        INodeNo(ino): INodeNo,
        _: FileHandle,
        offset: u64,
        data: &[u8],
        _: WriteFlags,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let mut v = self.0.lock().unwrap();
        attempt!(
            reply,
            v.edit(Edit::Write {
                ino,
                offset,
                data: data.into()
            })
        );
        reply.written(data.len() as u32);
    }
    fn flush(&self, _: &Request, _: INodeNo, _: FileHandle, _: LockOwner, reply: ReplyEmpty) {
        reply.ok();
    }
    fn fsync(&self, _: &Request, _: INodeNo, _: FileHandle, _: bool, reply: ReplyEmpty) {
        reply.ok();
    }
    fn fsyncdir(&self, _: &Request, _: INodeNo, _: FileHandle, _: bool, reply: ReplyEmpty) {
        reply.ok();
    }
    fn readdir(
        &self,
        _: &Request,
        INodeNo(ino): INodeNo,
        _: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let v = self.0.lock().unwrap();
        let dir = attempt!(reply, v.tree.files.get(&ino).ok_or(libc::ENOENT));
        let children = v
            .tree
            .files
            .iter()
            .filter(|(i, f)| f.parent == ino && **i != ino)
            .map(|(i, f)| (*i, kind(f.dir), f.name.as_str()));
        for (idx, (id, k, name)) in [(ino, kind(true), "."), (dir.parent, kind(true), "..")]
            .into_iter()
            .chain(children)
            .enumerate()
            .skip(offset as usize)
        {
            if reply.add(INodeNo(id), idx as u64 + 1, k, name) {
                break;
            }
        }
        reply.ok();
    }
    fn statfs(&self, _: &Request, _: INodeNo, reply: ReplyStatfs) {
        let v = self.0.lock().unwrap();
        let free = (v.limit - v.tree.size()) as u64 / 1024;
        reply.statfs(
            v.limit as u64 / 1024,
            free,
            free,
            MAX_FILES as u64,
            (MAX_FILES + 1 - v.tree.files.len()) as u64,
            1024,
            255,
            1024,
        );
    }
}
