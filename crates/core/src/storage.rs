//! Deterministic, bounded file operations shared by the Linux mount and
//! the replicated state machine. No host paths or local clock in replay.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub const PAGE: usize = 4096;
pub const MAX_KIB: u32 = 2 * 1024 * 1024;
pub const LARGE_PAGE: usize = 64 * 1024;
pub const MAX_PAGES: usize = 65536;
pub fn page_size(limit: usize) -> usize {
    if limit > 128 * 1024 * 1024 {
        LARGE_PAGE
    } else {
        PAGE
    }
}
pub fn page_budget(limit: usize) -> usize {
    limit.div_ceil(page_size(limit))
}
fn small_page() -> usize {
    PAGE
}
/// Content digest and visible prefix. Truncation never reveals the old suffix.
pub type Page = (String, u32);
pub const ROOT: u64 = 1;
pub const MAX_FILES: usize = 256;
pub const CHUNK: usize = 1024 * 1024;
pub const MAX_FRAME: usize = 8 * 1024 * 1024;
mod binary {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(d)?)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct File {
    pub parent: u64,
    pub name: String,
    pub dir: bool,
    pub mode: u16,
    pub modified: u64,
    // Only populated while upgrading an inline Phase 6.3 tree.
    #[serde(default, with = "binary", skip_serializing_if = "Vec::is_empty")]
    pub data: Vec<u8>,
    #[serde(default)]
    pub length: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blocks: BTreeMap<u32, Page>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tree {
    #[serde(default = "small_page")]
    pub page_bytes: usize,
    pub version: u64,
    pub next: u64,
    pub files: BTreeMap<u64, File>,
}
impl Default for Tree {
    fn default() -> Self {
        let root = File {
            parent: ROOT,
            name: String::new(),
            dir: true,
            mode: 0o755,
            modified: 0,
            data: vec![],
            length: 0,
            blocks: BTreeMap::new(),
        };
        Self {
            page_bytes: PAGE,
            version: 0,
            next: 2,
            files: BTreeMap::from([(ROOT, root)]),
        }
    }
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Edit {
    Create {
        parent: u64,
        name: String,
        mode: u16,
        dir: bool,
    },
    Set {
        ino: u64,
        size: Option<u64>,
        mode: Option<u16>,
    },
    Write {
        ino: u64,
        offset: u64,
        #[serde(with = "binary")]
        data: Vec<u8>,
    },
    Patch {
        ino: u64,
        end: u64,
        first: u32,
        pages: Vec<Page>,
    },
    Remove {
        ino: u64,
    },
    Rename {
        ino: u64,
        parent: u64,
        name: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Mutation {
    pub version: u64,
    pub time: u64,
    pub edit: Edit,
}
impl Mutation {
    // The high-frequency path uses fixed-width fields and the raw write,
    // avoiding a JSON/base64 round trip on both the mount and the TLS link.
    pub fn append_write(&self, out: &mut Vec<u8>) -> bool {
        let Edit::Write { ino, offset, data } = &self.edit else {
            return false;
        };
        out.push(b'W');
        for field in [self.version, self.time, *ino, *offset] {
            out.extend(field.to_le_bytes());
        }
        out.extend_from_slice(data);
        true
    }
    pub fn parse_write(frame: &[u8]) -> Option<Self> {
        if frame.first() != Some(&b'W') || !(34..=33 + CHUNK).contains(&frame.len()) {
            return None;
        }
        let field = |i: usize| u64::from_le_bytes(frame[i..i + 8].try_into().unwrap());
        Some(Self {
            version: field(1),
            time: field(9),
            edit: Edit::Write {
                ino: field(17),
                offset: field(25),
                data: frame[33..].to_vec(),
            },
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    Mounted {
        tree: Tree,
        limit: usize,
        batch: u32,
    },
    Saved,
    Bytes(#[serde(with = "binary")] Vec<u8>),
    Retry,
    Fenced,
}
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Fault {
    Invalid,
    Missing,
    NotDir,
    IsDir,
    Exists,
    NotEmpty,
    Full,
    Stale,
}

#[derive(Serialize, Deserialize)]
pub struct Fetch {
    pub ino: u64,
    pub offset: u64,
    pub size: u32,
    pub version: u64,
}
impl File {
    pub fn size(&self) -> usize {
        (self.length as usize).max(self.data.len())
    }
}
impl Tree {
    pub fn hashes(&self) -> impl Iterator<Item = &String> {
        self.files
            .values()
            .flat_map(|f| f.blocks.values().map(|(id, _)| id))
    }
    /// Validate imported manifests before admitting untrusted inode graphs.
    pub fn validate(&self, limit: usize) -> Result<(), Fault> {
        if !matches!(self.page_bytes, PAGE | LARGE_PAGE)
            || self.files.len() > MAX_FILES + 1
            || self.next <= ROOT
            || self.next == u64::MAX
            || self.version == u64::MAX
            || !self.file(ROOT)?.dir
            || self.file(ROOT)?.parent != ROOT
        {
            return Err(Fault::Invalid);
        }
        let mut names = std::collections::BTreeSet::new();
        let mut total = 0;
        for (&ino, f) in &self.files {
            if ino == 0
                || ino >= self.next
                || !f.data.is_empty()
                || f.mode > 0o777
                || f.length > limit as u64
                || (f.dir && f.length != 0)
            {
                return Err(Fault::Invalid);
            }
            total += f.size();
            if total > limit {
                return Err(Fault::Full);
            }
            if ino != ROOT {
                self.destination(f.parent, &f.name)?;
                if !names.insert((f.parent, &f.name)) {
                    return Err(Fault::Exists);
                }
                let mut p = f.parent;
                for _ in 0..self.files.len() {
                    if p == ROOT {
                        break;
                    }
                    p = self.file(p)?.parent;
                }
                if p != ROOT {
                    return Err(Fault::Invalid);
                }
            } else if !f.name.is_empty() {
                return Err(Fault::Invalid);
            }
            for (&n, (id, used)) in &f.blocks {
                if !valid_id(id)
                    || *used == 0
                    || *used as usize > self.page_bytes
                    || n as u64 * self.page_bytes as u64 + u64::from(*used) > f.length
                {
                    return Err(Fault::Invalid);
                }
            }
        }
        Ok(())
    }
    pub fn size(&self) -> usize {
        self.files.values().map(File::size).sum()
    }
    pub fn child(&self, parent: u64, name: &str) -> Option<u64> {
        self.files
            .iter()
            .find_map(|(i, f)| (f.parent == parent && f.name == name && *i != ROOT).then_some(*i))
    }
    fn file(&self, i: u64) -> Result<&File, Fault> {
        self.files.get(&i).ok_or(Fault::Missing)
    }
    fn destination(&self, p: u64, n: &str) -> Result<(), Fault> {
        if !self.file(p)?.dir {
            return Err(Fault::NotDir);
        }
        if n.is_empty() || n.len() > 255 || matches!(n, "." | "..") || n.contains(['/', '\0']) {
            return Err(Fault::Invalid);
        }
        Ok(())
    }
    fn empty(&self, i: u64) -> Result<(), Fault> {
        if i == ROOT {
            return Err(Fault::Invalid);
        }
        self.file(i)?;
        if self.files.values().any(|f| f.parent == i) {
            return Err(Fault::NotEmpty);
        }
        Ok(())
    }
    pub fn check(&self, m: &Mutation, limit: usize) -> Result<(), Fault> {
        if m.version != self.version {
            return Err(Fault::Stale);
        }
        let resize = |ino: u64, end: u64| {
            let f = self.file(ino)?;
            if f.dir {
                return Err(Fault::IsDir);
            }
            if end > limit.saturating_sub(self.size() - f.size()) as u64 {
                return Err(Fault::Full);
            }
            Ok(())
        };
        match &m.edit {
            Edit::Create { parent, name, .. } => {
                self.destination(*parent, name)?;
                if self.files.len() > MAX_FILES {
                    return Err(Fault::Full);
                }
                if self.child(*parent, name).is_some() {
                    return Err(Fault::Exists);
                }
            }
            Edit::Set { ino, size, .. } => {
                self.file(*ino)?;
                if let Some(n) = size {
                    resize(*ino, *n)?;
                }
            }
            Edit::Write { ino, offset, data } => {
                if data.len() > CHUNK {
                    return Err(Fault::Full);
                }
                resize(*ino, offset.saturating_add(data.len() as u64))?;
            }
            Edit::Patch {
                ino,
                end,
                first,
                pages,
            } => {
                if pages.is_empty()
                    || pages.len() > CHUNK / self.page_bytes + 1
                    || *end == 0
                    || ((*end - 1) / self.page_bytes as u64)
                        != u64::from(*first) + pages.len() as u64 - 1
                    || pages
                        .iter()
                        .any(|(id, n)| !valid_id(id) || *n == 0 || *n as usize > self.page_bytes)
                {
                    return Err(Fault::Invalid);
                }
                resize(*ino, *end)?;
            }
            Edit::Remove { ino } => self.empty(*ino)?,
            Edit::Rename { ino, parent, name } => {
                self.destination(*parent, name)?;
                let src = self.file(*ino)?;
                if *ino == ROOT {
                    return Err(Fault::Invalid);
                }
                let mut p = *parent;
                while p != ROOT {
                    if p == *ino {
                        return Err(Fault::Invalid);
                    }
                    p = self.file(p)?.parent;
                }
                if let Some(dst) = self.child(*parent, name)
                    && dst != *ino
                {
                    if self.file(dst)?.dir != src.dir {
                        return Err(Fault::Invalid);
                    }
                    self.empty(dst)?;
                }
            }
        }
        Ok(())
    }
    pub fn apply(&mut self, m: Mutation, limit: usize) -> Result<(), Fault> {
        self.check(&m, limit)?;
        let time = m.time;
        match m.edit {
            Edit::Create {
                parent,
                name,
                mode,
                dir,
            } => {
                self.files.insert(
                    self.next,
                    File {
                        parent,
                        name,
                        mode: mode & 0o777,
                        dir,
                        modified: time,
                        data: vec![],
                        length: 0,
                        blocks: BTreeMap::new(),
                    },
                );
                self.next += 1;
            }
            Edit::Set { ino, size, mode } => {
                let f = self.files.get_mut(&ino).unwrap();
                if let Some(n) = size {
                    f.length = n;
                    f.data.truncate(n as usize);
                    f.blocks.retain(|&idx, (_, used)| {
                        let remaining = n.saturating_sub(idx as u64 * self.page_bytes as u64);
                        *used = remaining.min(u64::from(*used)) as u32;
                        *used > 0
                    });
                }
                if let Some(mode) = mode {
                    f.mode = mode & 0o777;
                }
                f.modified = time;
            }
            Edit::Write { ino, offset, data } => {
                let f = self.files.get_mut(&ino).unwrap();
                let start = offset as usize;
                let end = start + data.len();
                f.length = f.length.max(end as u64);
                f.data.resize(f.size(), 0);
                f.data[start..end].copy_from_slice(&data);
                f.modified = time;
            }
            Edit::Patch {
                ino,
                first,
                end,
                pages,
            } => {
                let f = self.files.get_mut(&ino).unwrap();
                f.length = f.length.max(end);
                for (i, p) in pages.into_iter().enumerate() {
                    f.blocks.insert(first + i as u32, p);
                }
                f.modified = time;
            }
            Edit::Remove { ino } => {
                self.files.remove(&ino);
            }
            Edit::Rename { ino, parent, name } => {
                if let Some(dst) = self.child(parent, &name)
                    && dst != ino
                {
                    self.files.remove(&dst);
                }
                let f = self.files.get_mut(&ino).unwrap();
                f.name = name;
                f.parent = parent;
            }
        }
        self.version += 1;
        Ok(())
    }
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 43
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_file_edits_are_atomic_and_versioned() {
        let mut tree = Tree::default();
        let apply = |t: &mut Tree, edit| {
            t.apply(
                Mutation {
                    version: t.version,
                    time: 10,
                    edit,
                },
                8,
            )
        };
        let create = |parent, name: &str, dir| Edit::Create {
            parent,
            name: name.into(),
            mode: 0o644,
            dir,
        };
        apply(&mut tree, create(ROOT, "current", false)).unwrap();
        apply(&mut tree, create(ROOT, "staging", true)).unwrap();
        apply(&mut tree, create(3, "new", false)).unwrap();
        apply(
            &mut tree,
            Edit::Write {
                ino: 4,
                offset: 2,
                data: b"hello".to_vec(),
            },
        )
        .unwrap();
        let version = tree.version;
        assert_eq!(
            apply(
                &mut tree,
                Edit::Write {
                    ino: 2,
                    offset: 0,
                    data: vec![1, 2]
                }
            ),
            Err(Fault::Full)
        );
        assert_eq!(
            apply(
                &mut tree,
                Edit::Write {
                    ino: 2,
                    offset: u64::MAX,
                    data: vec![1]
                }
            ),
            Err(Fault::Full)
        );
        assert_eq!(
            apply(
                &mut tree,
                Edit::Rename {
                    ino: 3,
                    parent: 3,
                    name: "loop".into()
                }
            ),
            Err(Fault::Invalid)
        );
        assert_eq!(
            apply(&mut tree, Edit::Remove { ino: 3 }),
            Err(Fault::NotEmpty)
        );
        assert_eq!(
            apply(&mut tree, create(ROOT, "../host", false)),
            Err(Fault::Invalid)
        );
        assert_eq!(tree.version, version);
        apply(
            &mut tree,
            Edit::Rename {
                ino: 4,
                parent: ROOT,
                name: "current".into(),
            },
        )
        .unwrap();
        assert!(!tree.files.contains_key(&2));
        assert_eq!(tree.files[&4].data, b"\0\0hello");
        assert_eq!(
            tree.apply(
                Mutation {
                    version,
                    time: 11,
                    edit: Edit::Remove { ino: 4 }
                },
                8
            ),
            Err(Fault::Stale)
        );
        apply(
            &mut tree,
            Edit::Set {
                ino: 4,
                size: Some(4),
                mode: None,
            },
        )
        .unwrap();
        assert_eq!(tree.files[&4].data, b"\0\0he");
        apply(&mut tree, Edit::Remove { ino: 3 }).unwrap();
    }
}
