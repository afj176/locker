//! Immutable, self-indexing records. Segment offsets stay node-local.
//! Each record header protects its length and raw digest. Only an incomplete
//! trailing record can be discarded on restart. Payloads are verified on read.
use super::*;
use locker_core::storage::{LARGE_PAGE, valid_id};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
};

const SEGMENT: u64 = 16 * 1024 * 1024;
const HEADER: usize = 4 + 43 + 4 + 4;
const COMPRESSED: u32 = 1 << 31;
const MAGIC: &[u8; 4] = b"LKP1";
#[derive(Clone, Copy)]
struct Location {
    segment: u64,
    start: u64,
    len: u32,
    compressed: bool,
}
struct Segment {
    file: File,
    len: u64,
}
pub(super) struct Packs {
    root: PathBuf,
    segments: BTreeMap<u64, Segment>,
    records: HashMap<String, Location>,
}

fn header(id: &str, bytes: &[u8], compressed: bool, out: &mut Vec<u8>) {
    let pos = out.len();
    out.extend(MAGIC);
    out.extend(id.as_bytes());
    out.extend(((bytes.len() as u32) | if compressed { COMPRESSED } else { 0 }).to_le_bytes());
    out.extend(crc32fast::hash(&out[pos..]).to_le_bytes());
}
fn pathname(root: &Path, number: u64) -> PathBuf {
    root.join(format!("pack-{number:016x}.lpk"))
}
fn parse(bytes: &[u8], seg: u64, offset: usize) -> Result<(&str, Location)> {
    ensure!(
        bytes.len() >= HEADER && &bytes[..4] == MAGIC,
        "invalid pack header"
    );
    ensure!(
        crc32fast::hash(&bytes[..47 + 4]) == u32::from_le_bytes(bytes[51..55].try_into().unwrap()),
        "pack header checksum mismatch"
    );
    let id = std::str::from_utf8(&bytes[4..47])?;
    let n = u32::from_le_bytes(bytes[47..51].try_into().unwrap());
    let len = n & !COMPRESSED;
    ensure!(
        valid_id(id) && (1..=LARGE_PAGE as u32).contains(&len),
        "invalid pack record"
    );
    Ok((
        id,
        Location {
            segment: seg,
            start: offset as u64,
            len,
            compressed: n & COMPRESSED != 0,
        },
    ))
}
fn open_file(path: &Path) -> Result<File> {
    ensure!(path.symlink_metadata()?.is_file(), "unsafe pack path");
    Ok(OpenOptions::new().read(true).write(true).open(path)?)
}
impl Packs {
    pub fn open(root: &Path) -> Result<Self> {
        let mut files = vec![];
        for f in fs::read_dir(root)? {
            let f = f?;
            let Some(name) = f.file_name().to_str().map(String::from) else {
                continue;
            };
            if let Some(s) = name
                .strip_prefix("pack-")
                .and_then(|x| x.strip_suffix(".lpk"))
            {
                let number = u64::from_str_radix(s, 16)?;
                ensure!(f.path() == pathname(root, number), "invalid pack filename");
                files.push(number);
            }
        }
        files.sort_unstable();
        let mut db = Self {
            root: root.to_owned(),
            segments: BTreeMap::new(),
            records: HashMap::new(),
        };
        for number in files.iter().copied() {
            let mut f = open_file(&pathname(root, number))?;
            ensure!(f.metadata()?.len() <= SEGMENT, "oversized pack");
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            let mut pos = 0;
            while buf.len() - pos >= HEADER {
                let (id, record) = parse(&buf[pos..], number, pos)?;
                let end = pos + HEADER + record.len as usize;
                if end > buf.len() {
                    break;
                }
                db.records.insert(id.to_owned(), record);
                pos = end;
            }
            if pos < buf.len() {
                ensure!(Some(&number) == files.last(), "truncated sealed segment");
                f.set_len(pos as u64)?;
                f.sync_all()?;
            }
            db.segments.insert(
                number,
                Segment {
                    file: f,
                    len: pos as u64,
                },
            );
        }
        Ok(db)
    }
    pub fn totals(&self) -> (u64, u64, u64) {
        (
            self.segments.len() as u64,
            self.records.len() as u64,
            self.segments.values().map(|f| f.len).sum(),
        )
    }

    // An open file can outlive its directory entry. Forget a missing
    // segment during inspection so new repairs cannot append to an orphan.
    pub fn check_files(&mut self) -> Result<Vec<String>> {
        let mut gone = BTreeSet::new();
        for (&number, seg) in &self.segments {
            let path = pathname(&self.root, number);
            match path.symlink_metadata() {
                Ok(m) => {
                    ensure!(m.is_file() && m.len() == seg.len, "pack layout changed");
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        let open = seg.file.metadata()?;
                        ensure!(
                            m.ino() == open.ino() && m.dev() == open.dev(),
                            "pack was replaced"
                        );
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    gone.insert(number);
                }
                Err(e) => return Err(e.into()),
            }
        }
        if gone.is_empty() {
            return Ok(vec![]);
        }
        self.segments.retain(|id, _| !gone.contains(id));
        let mut lost = vec![];
        self.records.retain(|id, p| {
            if gone.contains(&p.segment) {
                lost.push(id.clone());
                false
            } else {
                true
            }
        });
        Ok(lost)
    }
    pub fn contains(&self, id: &str) -> bool {
        self.records.contains_key(id)
    }
    pub fn read(&mut self, id: &str) -> Result<Vec<u8>> {
        let p = self.records.get(id).context("unknown block")?;
        let file = &mut self
            .segments
            .get_mut(&p.segment)
            .context("missing pack")?
            .file;
        file.seek(SeekFrom::Start(p.start))?;
        let mut bytes = vec![0; HEADER + p.len as usize];
        file.read_exact(&mut bytes)?;
        let (stored, meta) = parse(&bytes, p.segment, p.start as usize)?;
        ensure!(
            stored == id && meta.len == p.len && meta.compressed == p.compressed,
            "pack index mismatch"
        );
        let raw = if p.compressed {
            depot::decode(&bytes[HEADER..])?
        } else {
            bytes.drain(..HEADER);
            bytes
        };
        ensure!(digest(&raw) == id, "block checksum mismatch");
        Ok(raw)
    }
    // Group every new extent for the request into one write and one sync.
    // Publish the in-memory index only after that barrier succeeds.
    pub fn append(&mut self, blocks: &[depot::Encoded<'_>]) -> Result<(u64, u64)> {
        let mut data = Vec::new();
        let mut added = vec![];
        let (mut raw, mut stored) = (0, 0);
        for b in blocks {
            if self.contains(&b.id) {
                if self.read(&b.id).is_ok() {
                    continue;
                }
                // An intact frame is essential for finding later records at
                // restart. Never hide structural damage by appending past it.
                let p = self.records[&b.id];
                let seg = self
                    .segments
                    .get_mut(&p.segment)
                    .context("missing segment")?;
                let mut h = [0; HEADER];
                seg.file.seek(SeekFrom::Start(p.start))?;
                seg.file.read_exact(&mut h)?;
                let (id, meta) = parse(&h, p.segment, p.start as usize)?;
                ensure!(
                    id == b.id && meta.len == p.len && meta.compressed == p.compressed,
                    "damaged pack frame"
                );
            }
            let loc = Location {
                segment: 0,
                start: data.len() as u64,
                len: b.bytes.len() as u32,
                compressed: b.compressed,
            };
            header(&b.id, b.bytes, b.compressed, &mut data);
            data.extend_from_slice(b.bytes);
            added.push((b.id.clone(), loc));
            raw += b.raw as u64;
            stored += b.bytes.len() as u64;
        }
        if data.is_empty() {
            return Ok((0, 0));
        }
        ensure!(data.len() as u64 <= SEGMENT, "oversized pack append");
        let mut number = self.segments.last_key_value().map_or(0, |(n, _)| *n);
        if self
            .segments
            .get(&number)
            .is_none_or(|p| p.len + data.len() as u64 > SEGMENT)
        {
            number = number.checked_add(1).context("segment overflow")?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(pathname(&self.root, number))?;
            depot::sync_dir(&self.root)?;
            self.segments.insert(number, Segment { file, len: 0 });
        }
        let seg = self.segments.get_mut(&number).unwrap();
        seg.file.seek(SeekFrom::Start(seg.len))?;
        if let Err(e) = seg.file.write_all(&data).and_then(|_| seg.file.sync_data()) {
            seg.file.set_len(seg.len)?;
            seg.file.sync_all()?;
            return Err(e.into());
        }
        for (id, mut loc) in added {
            loc.segment = number;
            loc.start += seg.len;
            self.records.insert(id, loc);
        }
        seg.len += data.len() as u64;
        Ok((raw, stored))
    }
    // Compare protected bytes to physical length using the resident index.
    // Fully live segments cost no disk I/O. Recheck pins during compaction.
    pub fn candidates(&self, live: &BTreeSet<String>) -> Vec<u64> {
        let mut kept = HashMap::<u64, u64>::new();
        for (id, loc) in &self.records {
            if live.contains(id) {
                *kept.entry(loc.segment).or_default() += HEADER as u64 + u64::from(loc.len);
            }
        }
        self.segments
            .iter()
            .filter_map(|(&n, file)| {
                (kept.get(&n).copied().unwrap_or_default() < file.len).then_some(n)
            })
            .collect()
    }
    pub fn collect(
        &mut self,
        number: u64,
        live: &BTreeSet<String>,
        pins: &BTreeSet<String>,
    ) -> Result<(Vec<String>, u64)> {
        let Some(seg) = self.segments.get_mut(&number) else {
            return Ok((vec![], 0));
        };
        let mut bytes = Vec::with_capacity(seg.len as usize);
        seg.file.rewind()?;
        seg.file.read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 == seg.len, "pack length changed");
        let mut remove = vec![];
        let mut moved = vec![];
        let (mut read, mut write) = (0, 0);
        while read < bytes.len() {
            let (id, loc) = parse(&bytes[read..], number, read)?;
            let end = read + HEADER + loc.len as usize;
            ensure!(end <= bytes.len(), "short pack");
            if self
                .records
                .get(id)
                .is_some_and(|p| p.segment == number && p.start == read as u64)
            {
                if live.contains(id) || pins.contains(id) {
                    moved.push((id.to_owned(), write as u64));
                    if read != write {
                        bytes.copy_within(read..end, write);
                    }
                    write += end - read;
                } else {
                    remove.push(id.to_owned());
                }
            }
            read = end;
        }
        if write == read {
            return Ok((vec![], 0));
        }
        let path = pathname(&self.root, number);
        // Windows requires closing our destination handle before replacement.
        // The depot mutex excludes readers throughout the swap.
        let replace = if write == 0 {
            None
        } else {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.root)?;
            tmp.write_all(&bytes[..write])?;
            tmp.as_file().sync_all()?;
            Some(tmp)
        };
        self.segments.remove(&number);
        let result = match replace {
            Some(tmp) => tmp.persist(&path).map(Some).map_err(|e| e.error),
            None => fs::remove_file(&path).map(|()| None),
        };
        if let Some(file) = match result {
            Ok(file) => file,
            Err(e) => {
                let file = open_file(&path)?;
                self.segments.insert(
                    number,
                    Segment {
                        file,
                        len: read as u64,
                    },
                );
                return Err(e.into());
            }
        } {
            self.segments.insert(
                number,
                Segment {
                    file,
                    len: write as u64,
                },
            );
            for (id, pos) in moved {
                self.records.get_mut(&id).unwrap().start = pos;
            }
        }
        for id in &remove {
            self.records.remove(id);
        }
        depot::sync_dir(&self.root)?;
        Ok((remove, (read - write) as u64))
    }
}
