use super::*;
use locker_core::storage::{CHUNK, Edit, LARGE_PAGE, Mutation};
use std::io::Write;

#[test]
fn recovering_deltas_keeps_commits_and_replaces_only_uncommitted_entries() {
    use journal::Journal;
    use raft::eraftpb::Entry;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("state");
    let open = || Journal::open(path.clone()).unwrap();
    let mut j = open();
    j.hard.term = 1;
    j.persist().unwrap();
    let entry = |index, term| Entry {
        index,
        term,
        ..Entry::default()
    };
    j.entries.push(entry(1, 1));
    j.hard.commit = 1;
    j.persist().unwrap();
    j.entries.push(entry(2, 1));
    j.persist().unwrap();
    j.truncate(1);
    j.hard.term = 2;
    j.entries.push(entry(2, 2));
    j.persist().unwrap();
    assert_eq!(open().entries[1].term, 2);
    drop(j);
    let mut bytes = fs::read(&path).unwrap();
    bytes.truncate(bytes.len() - 1);
    fs::write(&path, bytes).unwrap();
    let mut j = open();
    assert_eq!(j.committed().len(), 1);
    assert_eq!(j.entries[1].term, 1);
    j.truncate(1);
    j.hard.term = 3;
    j.persist().unwrap();
    drop(j);
    assert_eq!(open().entries.len(), 1);
    assert_eq!(open().hard.term, 3);
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path, bytes).unwrap();
    assert!(Journal::open(path).is_err());
}

#[test]
fn packed_collection_honors_fences_and_recovers_torn_tails() {
    let root = tempfile::tempdir().unwrap();
    let open = || depot::Depot::node(root.path()).unwrap();
    let db = open();
    let page = |v| {
        let bytes = vec![v; LARGE_PAGE];
        (digest(&bytes), bytes)
    };
    let (a, b, c) = (page(1), page(2), page(3));
    let pages = BTreeMap::from([a.clone(), b.clone(), c.clone()]);
    db.save(&pages).unwrap();
    let mut files = fs::read_dir(root.path().join("blocks")).unwrap();
    let path = files.next().unwrap().unwrap().path();
    assert!(files.next().is_none());
    let original = fs::metadata(&path).unwrap().len();
    assert!(original < LARGE_PAGE as u64);
    db.start(2);
    let pin = BTreeMap::from([b.clone()]);
    assert!(db.store(&pin, Some(1)).is_err());
    db.store(&pin, Some(2)).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), original);
    db.sweep(2, BTreeSet::from([c.0.clone()])).unwrap();
    drop(db);
    let size = fs::metadata(&path).unwrap().len();
    assert!(size < original);
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"LKP1")
        .unwrap();
    let db = open();
    assert_eq!(fs::metadata(&path).unwrap().len(), size);
    assert!(db.read(&a.0).is_err());
    assert_eq!(db.read(&b.0).unwrap(), b.1);
    assert_eq!(db.read(&c.0).unwrap(), c.1);
    drop(db);
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path, &bytes).unwrap();
    let db = open();
    assert!(db.read(&b.0).is_err() || db.read(&c.0).is_err());
    db.save(&pin).unwrap();
    db.save(&BTreeMap::from([c.clone()])).unwrap();
    drop(db);
    assert_eq!(open().read(&b.0).unwrap(), b.1);
    assert_eq!(open().read(&c.0).unwrap(), c.1);
    bytes[20] ^= 1;
    fs::write(&path, bytes).unwrap();
    assert!(depot::Depot::node(root.path()).is_err());
}

#[test]
fn read_legacy_deflate_alongside_lz4_and_raw_magic() {
    use flate2::{Compression, write::DeflateEncoder};
    let tmp = tempfile::tempdir().unwrap();
    let db = depot::Depot::node(tmp.path()).unwrap();
    let data = vec![9; LARGE_PAGE];
    let mut old = DeflateEncoder::new(b"LK65Z".to_vec(), Compression::fast());
    old.write_all(&data).unwrap();
    fs::write(
        tmp.path().join("blocks").join(digest(&data)),
        old.finish().unwrap(),
    )
    .unwrap();
    assert_eq!(db.read(&digest(&data)).unwrap(), data);
    let mut fast = depot::encode(&data, true).unwrap().into_owned();
    assert!(fast.starts_with(b"LK66L"));
    assert_eq!(depot::decode(&fast).unwrap(), data);
    fast[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(depot::decode(&fast).is_err());
    let raw = b"LK66Lhello".to_vec();
    db.save(&BTreeMap::from([(digest(&raw), raw.clone())]))
        .unwrap();
    assert_eq!(db.read(&digest(&raw)).unwrap(), raw);
}

#[test]
fn bounded_binary_write_and_unaligned_full_batch() {
    let m = Mutation {
        version: 7,
        time: 9,
        edit: Edit::Write {
            ino: 2,
            offset: 1,
            data: vec![0xab; CHUNK],
        },
    };
    let mut out = vec![];
    assert!(m.append_write(&mut out));
    let parsed = Mutation::parse_write(&out).unwrap();
    assert_eq!(parsed.version, 7);
    assert_eq!(parsed.time, 9);
    assert!(matches!(parsed.edit,Edit::Write {ino:2,offset:1,data} if data==vec![0xab;CHUNK]));
    assert!(Mutation::parse_write(&out[..33]).is_none());
    out.push(0);
    assert!(Mutation::parse_write(&out).is_none());
    let mut frame = vec![];
    for _ in 0..257 {
        blocks::put_frame(&mut frame, &[3; 4096], true).unwrap();
    }
    assert_eq!(blocks::parse(&frame).unwrap().len(), 257);
    blocks::put_frame(&mut frame, &[1; 1], false).unwrap();
    assert!(blocks::parse(&frame).is_err());
}
