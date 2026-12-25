//! Point-in-time metadata snapshots and immutable operator-side backup sets.
use super::*;
use locker_core::storage::{MAX_KIB, Tree, valid_id};
use std::io::Write;
pub(super) mod desktop;

pub(super) const CONTEXT: &[u8] = b"volume-admin-v1";
const MANIFEST_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(super) struct Action {
    pub name: String,
    pub keep: usize,
    pub restore: Option<Box<Tree>>,
    pub epoch: u64,
    #[serde(default)]
    pub gc: u64,
}
fn retained(s: &state::Data, op: &Action) -> Vec<Tree> {
    let mut list = s.snapshots.get(&op.name).cloned().unwrap_or_default();
    if let Some(t) = s.disks.get(&op.name)
        && list.last().is_none_or(|v| v.version != t.version)
    {
        list.push(t.clone());
    }
    if list.len() > op.keep {
        list.drain(..list.len() - op.keep);
    }
    list
}
pub(super) fn validate(s: &state::Data, op: &Action, epoch: u64) -> Result<()> {
    ensure!(op.epoch == epoch, "membership changed, retry");
    ensure!(
        (1..=16).contains(&op.keep) && locker_core::valid_name(&op.name),
        "invalid snapshot policy"
    );
    ensure!(
        s.world.next.is_none() && s.world.goal.is_none() && !s.world.draining,
        "wait for the fleet update to finish"
    );
    if let Some(tree) = &op.restore {
        ensure!(s.world.gc == op.gc, "storage changed during restore");
        ensure!(
            s.world.active.is_none(),
            "stop this project with locker down before restoring"
        );
        tree.validate(MAX_KIB as usize * 1024)
            .map_err(|e| anyhow::anyhow!("invalid backup: {e:?}"))?;
        let other: usize = s
            .disks
            .iter()
            .filter(|(n, _)| **n != op.name)
            .map(|(_, t)| t.size())
            .sum();
        ensure!(
            (s.disks.contains_key(&op.name) || s.disks.len() < 16)
                && other + tree.size() <= MAX_KIB as usize * 1024,
            "restore would exceed fleet capacity"
        );
        let pages: usize = s
            .disks
            .iter()
            .filter(|(n, _)| **n != op.name)
            .map(|(_, t)| t.size().div_ceil(t.page_bytes))
            .sum();
        ensure!(
            pages + tree.size().div_ceil(tree.page_bytes) <= locker_core::storage::MAX_PAGES,
            "restore exceeds metadata capacity"
        );
        let depot = s.depot.as_ref().context("no store")?;
        ensure!(
            tree.hashes().all(|id| depot.known(id)),
            "upload all restore blocks to the current leader first"
        );
    } else {
        ensure!(
            s.disks.contains_key(&op.name),
            "no committed data for {}",
            op.name
        );
    }
    let mut snapshots = s.snapshots.clone();
    snapshots.insert(op.name.clone(), retained(s, op));
    ensure!(
        serde_json::to_vec(&snapshots)?.len() <= 6 * 1024 * 1024,
        "snapshot metadata budget exceeded, reduce keep"
    );
    Ok(())
}

pub(super) fn commit(s: &mut state::Data, op: Action, id: String) {
    let list = retained(s, &op);
    s.snapshots.insert(op.name.clone(), list);
    if let Some(mut tree) = op.restore {
        tree.version = s
            .disks
            .get(&op.name)
            .map_or(0, |t| t.version)
            .max(tree.version)
            + 1;
        s.world.receipts.remove(&op.name);
        s.disks.insert(op.name, *tree);
    }
    s.world.id = id;
    s.world.error = None;
}

pub(super) fn inspect(
    s: &state::Data,
    name: String,
    version: Option<u64>,
    list: bool,
) -> Result<Reply> {
    if list {
        let mut text = format!("Volume {name}   saved versions");
        for tree in s.snapshots.get(&name).into_iter().flatten() {
            text.push_str(&format!(
                "\n  {}   {} bytes   {} entries",
                tree.version,
                tree.size(),
                tree.files.len() - 1
            ));
        }
        return Ok(Reply::Text(text));
    }
    let tree = match version {
        None => s.disks.get(&name),
        Some(v) => s
            .snapshots
            .get(&name)
            .and_then(|l| l.iter().find(|t| t.version == v)),
    }
    .context("volume or snapshot does not exist")?;
    Ok(Reply::Manifest(Box::new(tree.clone())))
}

#[derive(clap::Args)]
pub(crate) struct Volume {
    #[arg(short = 'f', long, global = true)]
    file: Option<PathBuf>,
    #[arg(short = 'p', long, global = true)]
    project: Option<String>,
    #[command(subcommand)]
    command: Operation,
}
#[derive(clap::Subcommand)]
enum Operation {
    /// Show per-voter replication, disk pressure, collection and integrity metrics
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Ask every data owner to verify the live and snapshot blocks now
    Scrub,
    /// Run the operator's TOML backup schedule in the foreground
    Watch {
        /// Check for due backups once and exit
        #[arg(long)]
        once: bool,
    },
    /// Save a copy-on-write point in the live fleet
    Snapshot { name: String },
    /// Show versions available for restore
    List { name: String },
    /// Export current or snapshotted blocks to the configured backup directory
    Backup {
        name: String,
        #[arg(long)]
        snapshot: Option<u64>,
    },
    /// Restore a stopped project from a saved version or a backup ID
    Restore {
        name: String,
        #[arg(long, conflicts_with = "backup", required_unless_present = "backup")]
        snapshot: Option<u64>,
        #[arg(long)]
        backup: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    name: String,
    tree: Tree,
}

fn directory(base: &Path, relative: &str, name: &str) -> Result<PathBuf> {
    let mut path = base.to_owned();
    for part in relative.split('/').chain([name]) {
        path.push(part);
        if !path.try_exists()? {
            #[cfg_attr(windows, allow(unused_mut))]
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&path)?;
        }
        ensure!(path.symlink_metadata()?.is_dir(), "unsafe backup directory");
    }
    Ok(path)
}
fn load(dir: &Path, id: &str, name: &str) -> Result<Tree> {
    ensure!(
        valid_id(id),
        "use the backup ID printed by locker volume backup"
    );
    let path = dir.join(format!("{id}.json"));
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_file() && m.len() <= MANIFEST_LIMIT as u64,
        "invalid backup manifest"
    );
    let bytes = fs::read(path)?;
    ensure!(digest(&bytes) == id, "backup manifest checksum mismatch");
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    ensure!(
        manifest.format == 1 && manifest.name == name,
        "backup volume or format mismatch"
    );
    Ok(manifest.tree)
}
fn pages(tree: &Tree) -> Vec<String> {
    tree.hashes()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
fn check_lengths(tree: &Tree, db: &blocks::Depot) -> Result<()> {
    for f in tree.files.values() {
        for (id, n) in f.blocks.values() {
            ensure!(db.read(id)?.len() >= *n as usize, "invalid block extent");
        }
    }
    Ok(())
}
async fn export(
    t: &Transport,
    dir: &Path,
    name: String,
    tree: Tree,
    compress: bool,
    quiet: bool,
) -> Result<String> {
    let db = blocks::Depot::open(dir)?;
    db.compress
        .store(compress, std::sync::atomic::Ordering::Relaxed);
    let ids = pages(&tree);
    let mut copied = 0;
    for chunk in ids.chunks(blocks::BATCH) {
        let need: Vec<_> = chunk
            .iter()
            .filter(|id| db.read(id).is_err())
            .cloned()
            .collect();
        if need.is_empty() {
            continue;
        }
        db.save(&blocks::fetch(t, &need).await?)?;
        copied += need.len();
    }
    check_lengths(&tree, &db)?;
    let data = serde_json::to_vec(&Manifest {
        format: 1,
        name,
        tree,
    })?;
    ensure!(data.len() <= MANIFEST_LIMIT, "oversized backup manifest");
    let id = digest(&data);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(format!("{id}.json")))?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    if !quiet {
        println!(
            "Backup {id}   {copied} new blocks   {} reused\n{}",
            ids.len() - copied,
            dir.display()
        );
    }
    Ok(id)
}

// Keep the intersection of complete recipients across all batches. Never
// commit a restore on the strength of different majorities for each page.
async fn upload(
    t: &Transport,
    tree: &Tree,
    source: Option<&blocks::Depot>,
    gc: u64,
    policy: locker_core::StoragePolicy,
) -> Result<()> {
    let roster = t.directory();
    let mut complete: Vec<_> = roster.voters().cloned().collect();
    for chunk in pages(tree).chunks(blocks::BATCH) {
        let batch = match source {
            Some(db) => blocks::select(db, chunk)?,
            None => blocks::fetch(t, chunk).await?,
        };
        ensure!(batch.len() == chunk.len(), "incomplete backup");
        let bytes = blocks::pack(&batch, policy.compression)?;
        let mut ok = Vec::new();
        for peer in complete {
            if wire::push(t, &peer, gc, &bytes).await.is_ok() {
                ok.push(peer);
            }
        }
        ensure!(
            ok.len()
                >= policy
                    .replicas
                    .unwrap_or_else(|| roster.voters().count() / 2 + 1),
            "restore needs a durable majority"
        );
        complete = ok;
    }
    Ok(())
}

pub(crate) fn run(v: Volume) -> Result<u8> {
    let file = crate::project_file(v.file)?.canonicalize()?;
    let (project, spec) = crate::load_project(&file, v.project.as_deref(), None)?;
    let spec = spec.context("native fleet required")?;
    let t = operator(project.name())?;
    if let Operation::Status { json } = v.command {
        return execute(&t, Request::Storage { json });
    }
    if matches!(v.command, Operation::Scrub) {
        return execute(&t, Request::Scrub);
    }
    if let Operation::Watch { once } = v.command {
        let jobs = jobs(&file, &spec)?;
        ensure!(
            !jobs.is_empty(),
            "configure every_seconds in cluster.protection"
        );
        runtime()?.block_on(watch(t, jobs, once))?;
        return Ok(0);
    }
    let name = match &v.command {
        Operation::Watch { .. } | Operation::Status { .. } | Operation::Scrub => unreachable!(),
        Operation::Snapshot { name }
        | Operation::List { name }
        | Operation::Backup { name, .. }
        | Operation::Restore { name, .. } => name.clone(),
    };
    let limit = *spec
        .storage
        .get(&name)
        .context("declare this volume in cluster.storage")? as usize
        * 1024;
    let policy = spec.protection.get(&name);
    let keep = policy.map_or(3, |p| p.keep);
    let root = || {
        directory(
            file.parent().unwrap(),
            &policy
                .context("set cluster.protection.<name>.backup_dir")?
                .backup_dir,
            &name,
        )
    };
    let rt = runtime()?;
    let mut leader = None;
    let status = rt.block_on(contact(&t, &Request::Status, &mut leader))?;
    if matches!(v.command, Operation::Restore { .. }) {
        ensure!(
            matches!(
                status,
                Reply::Status {
                    active: false,
                    pending: false,
                    ..
                }
            ),
            "stop this project with locker down before restoring"
        );
    }
    let epoch = t.directory().epoch;
    let get = |version| -> Result<Tree> {
        let req = Request::Inspect {
            name: name.clone(),
            version,
            list: false,
        };
        let Reply::Manifest(tree) = rt.block_on(contact(&t, &req, &mut leader.clone()))? else {
            bail!("missing volume manifest")
        };
        Ok(*tree)
    };
    let gc = match &status {
        Reply::Status { gc, .. } => *gc,
        _ => bail!("missing storage fence"),
    };
    let restore = match v.command {
        Operation::Watch { .. } | Operation::Status { .. } | Operation::Scrub => unreachable!(),
        Operation::List { .. } => {
            return execute(
                &t,
                Request::Inspect {
                    name,
                    version: None,
                    list: true,
                },
            );
        }
        Operation::Snapshot { .. } => None,
        Operation::Backup { snapshot, .. } => {
            let tree = get(snapshot)?;
            rt.block_on(export(
                &t,
                &root()?,
                name,
                tree,
                spec.storage_policy.compression,
                false,
            ))?;
            return Ok(0);
        }
        Operation::Restore {
            snapshot, backup, ..
        } => {
            let (tree, db) = if let Some(id) = backup {
                let dir = root()?;
                let tree = load(&dir, &id, &name)?;
                (tree, Some(blocks::Depot::open(&dir)?))
            } else {
                (get(snapshot)?, None)
            };
            tree.validate(limit)
                .map_err(|e| anyhow::anyhow!("invalid manifest or insufficient quota: {e:?}"))?;
            if let Some(db) = &db {
                check_lengths(&tree, db)?;
            }
            rt.block_on(upload(&t, &tree, db.as_deref(), gc, spec.storage_policy))?;
            Some(Box::new(tree))
        }
    };
    execute(
        &t,
        Request::Protect {
            id: request_id()?,
            op: Action {
                name,
                keep,
                restore,
                epoch,
                gc,
            },
        },
    )
}

pub(super) struct Job {
    name: String,
    dir: PathBuf,
    every: Duration,
    compress: bool,
}
pub(super) fn jobs(file: &Path, spec: &Cluster) -> Result<Vec<Job>> {
    let mut jobs = vec![];
    for (name, p) in &spec.protection {
        if let Some(seconds) = p.every_seconds {
            let path = file.canonicalize()?;
            jobs.push(Job {
                name: name.clone(),
                dir: directory(path.parent().unwrap(), &p.backup_dir, name)?,
                every: Duration::from_secs(seconds),
                compress: spec.storage_policy.compression,
            });
        }
    }
    Ok(jobs)
}
async fn due(t: &Transport, job: &Job) -> Result<()> {
    let lock_path = job.dir.join(".schedule.lock");
    if let Ok(m) = lock_path.symlink_metadata() {
        ensure!(m.is_file(), "invalid backup lock");
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    let state = job.dir.join(".last-backup");
    if let Ok(m) = state.symlink_metadata() {
        ensure!(m.is_file(), "invalid backup timestamp");
        if m.modified()?.elapsed().is_ok_and(|age| age < job.every) {
            return Ok(());
        }
    }
    let mut leader = None;
    contact(t, &Request::Status, &mut leader).await?;
    let request = Request::Inspect {
        name: job.name.clone(),
        version: None,
        list: false,
    };
    let Reply::Manifest(tree) = contact(t, &request, &mut leader).await? else {
        bail!("missing volume manifest")
    };
    let id = export(t, &job.dir, job.name.clone(), *tree, job.compress, false).await?;
    let mut file = tempfile::NamedTempFile::new_in(&job.dir)?;
    writeln!(file, "{id}")?;
    file.as_file().sync_all()?;
    file.persist(state)?;
    Ok(())
}
pub(super) async fn watch(t: Arc<Transport>, jobs: Vec<Job>, once: bool) -> Result<()> {
    loop {
        let mut failures = 0;
        for job in &jobs {
            if let Err(e) = due(&t, job).await {
                failures += 1;
                eprintln!("scheduled backup {}: {e:#}", job.name);
            }
        }
        if once {
            ensure!(failures == 0, "{failures} backup jobs failed");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(if failures == 0 { 1 } else { 5 })).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_restore_requires_a_complete_checksummed_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let db = blocks::Depot::open(dir).unwrap();
        let raw = vec![1, 2, 3];
        let page = digest(&raw);
        let mut tree = Tree::default();
        let mut f = tree.files[&1].clone();
        f.name = "saved".into();
        f.dir = false;
        f.length = 3;
        f.blocks.insert(0, (page.clone(), 3));
        tree.files.insert(2, f);
        tree.next = 3;
        let bytes = serde_json::to_vec(&Manifest {
            format: 1,
            name: "ledger".into(),
            tree,
        })
        .unwrap();
        let id = digest(&bytes);
        let path = dir.join(format!("{id}.json"));
        fs::write(&path, &bytes).unwrap();
        assert!(load(dir, "../other", "ledger").is_err());
        assert!(load(dir, &id, "another").is_err());
        let tree = load(dir, &id, "ledger").unwrap();
        tree.validate(1024).unwrap();
        assert!(check_lengths(&tree, &db).is_err());
        db.save(&BTreeMap::from([(page.clone(), raw)])).unwrap();
        check_lengths(&tree, &db).unwrap();
        fs::write(dir.join("blocks").join(page), [3, 2, 1]).unwrap();
        assert!(check_lengths(&tree, &db).is_err());
        fs::write(&path, [bytes, b" ".to_vec()].concat()).unwrap();
        assert!(load(dir, &id, "ledger").is_err());
    }
}
