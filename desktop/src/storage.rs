//! Remote storage is addressed by profile and project. Only native code
//! resolves paths, operator credentials, inventory ids and review fences.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
#[path = "storage_host.rs"]
mod host;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn valid(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}
fn folder(path: &Path, p: &Profile) -> PathBuf {
    let key = match p {
        Profile::Host { alias } => format!("host/{alias}"),
        Profile::Fleet { pin, .. } => format!("fleet/{pin}"),
    };
    path.with_file_name("recovery")
        .join(hex(&Sha256::digest(key.as_bytes())))
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn private(dir: &Path) -> Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)?;
    ensure!(
        dir.symlink_metadata()?.is_dir(),
        "Unsafe backup destination"
    );
    Ok(())
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Schedule {
    seconds: u64,
    next: u64,
    success: u64,
    result: String,
}
type Jobs = BTreeMap<String, Schedule>;
fn jobs(path: &Path, p: &Profile) -> Result<Jobs> {
    let file = folder(path, p).join("schedule.json");
    if !file.try_exists()? {
        return Ok(Jobs::new());
    }
    Ok(serde_json::from_slice(&fs::read(file)?)?)
}
fn save(path: &Path, p: &Profile, records: &Jobs) -> Result<()> {
    let dir = folder(path, p);
    private(&dir)?;
    let tmp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(tmp.as_file(), records)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join("schedule.json"))?;
    Ok(())
}
pub(super) fn forget(path: &Path, p: &Profile) -> Result<()> {
    let file = folder(path, p).join("schedule.json");
    if file.try_exists()? {
        fs::remove_file(file)?;
    }
    Ok(())
}

#[derive(Clone)]
struct Target {
    instances: Option<Value>,
    profile: Profile,
    path: PathBuf,
    project: String,
    name: String,
}
impl Target {
    fn key(&self) -> String {
        format!("{}/{}", self.project, self.name)
    }
    fn dir(&self) -> PathBuf {
        let root = folder(&self.path, &self.profile);
        match self.profile {
            Profile::Host { .. } => root.join(&self.project).join(&self.name),
            Profile::Fleet { .. } => root,
        }
    }
    fn invoke(
        &self,
        cli: &Command,
        action: &str,
        point: Option<&str>,
        guard: Option<&str>,
    ) -> Result<Value> {
        ensure!(
            valid(&self.project) && valid(&self.name),
            "Invalid volume target"
        );
        let dir = self.dir();
        private(&dir)?;
        let data = match &self.profile {
            Profile::Fleet { project, .. } => {
                ensure!(project == &self.project, "Wrong project for operator");
                let mut c = operations::base(cli);
                c.args(["fleet", "console"]);
                self.profile.bind(&mut c)?;
                c.arg("--vault")
                    .arg(&dir)
                    .args(["--volume", &self.name, "--vault-action", action]);
                if let Some(point) = point {
                    c.arg("--point").arg(point);
                }
                if let Some(guard) = guard {
                    c.arg(format!("--expect={guard}"));
                }
                query(&mut c)?
            }
            Profile::Host { alias } => host::operation(self, alias, action, point, guard)?,
        };
        ensure!(
            data["version"] == 1 && data["project"] == self.project && data["name"] == self.name,
            "Storage response belongs to another volume"
        );
        Ok(data)
    }
    fn record(&self, result: &Result<Value>, automatic: bool) -> Result<()> {
        let mut items = jobs(&self.path, &self.profile)?;
        let job = items.entry(self.key()).or_default();
        let t = now();
        match result {
            Ok(data) => {
                job.success = t;
                job.result = data["message"].as_str().unwrap_or("Backup complete").into();
            }
            Err(e) => job.result = format!("Backup failed · {e:#}"),
        }
        if job.seconds > 0 && (automatic || result.is_ok()) {
            job.next = t.saturating_add(if result.is_ok() {
                job.seconds
            } else {
                job.seconds.min(300)
            });
        }
        save(&self.path, &self.profile, &items)
    }
}

struct Review {
    target: Target,
    index: usize,
    id: u64,
    view: Value,
}
impl Review {
    fn authorize(&self, req: &Request) -> Result<()> {
        let op = req.value.as_deref().context("Choose an action")?;
        let v = &self.view;
        ensure!(
            req.revision == Some(self.id) && req.index == Some(self.index),
            "Stale storage review"
        );
        let selected = req.point.as_deref();
        if matches!(op, "restore" | "verify") || selected.is_some() {
            let point = selected.context("Select a recovery point")?;
            let (group, key) = if let Some(key) = point.strip_prefix("s-") {
                ("snapshots", key)
            } else {
                (
                    "backups",
                    point.strip_prefix("b-").context("Invalid point")?,
                )
            };
            ensure!(
                matches!(op, "restore" | "verify") || op == "backup" && group == "snapshots",
                "Unexpected recovery point"
            );
            ensure!(
                v[group]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r["damaged"] != true
                        && r.get("id")
                            .or_else(|| r.get("version"))
                            .and_then(Value::as_str)
                            == Some(key))),
                "Recovery point unavailable"
            );
        }
        match op {
            "restore" => ensure!(
                v["active"] == false
                    && v["pending"] != true
                    && v["blocked"].is_null()
                    && req.confirm.as_deref() == Some(&self.target.key()),
                "Stop the project and confirm the exact volume name"
            ),
            "stop" => ensure!(
                v["active"] == true
                    && v["pending"] != true
                    && req.confirm.as_deref() == Some(&self.target.project),
                "Confirm the project to stop"
            ),
            "snapshot" => ensure!(v["pending"] != true, "Wait for deployment to finish"),
            "scrub" => ensure!(
                matches!(self.target.profile, Profile::Fleet { .. }),
                "Select a cluster"
            ),
            "backup" | "verify" => {}
            "schedule" => ensure!(
                matches!(req.seconds, Some(0 | 60..=2_592_000)),
                "Choose 1 minute to 30 days"
            ),
            _ => bail!("Unknown storage action"),
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Manager {
    review: Option<Review>,
    status: Arc<Mutex<Value>>,
    foreground: Arc<Mutex<Value>>,
}
impl Manager {
    pub(super) fn busy(&self) -> bool {
        self.status.lock().unwrap()["busy"] == true
    }
    pub(super) fn clear(&mut self) {
        self.review = None;
    }
    fn start(
        &mut self,
        target: Target,
        cli: Command,
        op: String,
        point: Option<String>,
        guard: Option<String>,
        automatic: bool,
    ) -> Value {
        if !automatic {
            self.clear();
        }
        let status = self.status.clone();
        // A scheduled run may start before the UI collects the last
        // interactive result. Preserve it across background runs.
        let foreground = self.foreground.clone();
        let key = target.key();
        let label = match op.as_str() {
            "stop" => "Stopping project",
            "snapshot" => "Saving snapshot",
            "backup" => "Backing up",
            "scrub" => "Requesting integrity check",
            "restore" => "Restoring",
            "verify" => "Verifying",
            _ => "Working on",
        };
        let started = json!({"busy":true,"message":format!("{label} · {key}")});
        if !automatic {
            *foreground.lock().unwrap() = started.clone();
        }
        *status.lock().unwrap() = started.clone();
        std::thread::spawn(move || {
            let mut result = target.invoke(&cli, &op, point.as_deref(), guard.as_deref());
            if op == "backup"
                && point.is_none()
                && let Err(e) = target.record(&result, automatic)
            {
                result = Err(e.context("Could not save schedule status. Check the backup list."));
            }
            let done = match result {
                Ok(data) => json!({"busy":false,"message":data["message"],"failed":false}),
                Err(e) => json!({"busy":false,"failed":true,"message":format!("{key} · {e:#}")}),
            };
            let mut status = status.lock().unwrap();
            if !automatic {
                *foreground.lock().unwrap() = done.clone();
            }
            *status = done;
        });
        started
    }
}
impl Connections {
    pub(super) fn run_backup(&mut self, cli: Command, t: u64) -> u64 {
        // Keep only the oldest eligible job, including deadlines in the
        // future. No profile clone or queued work for a sleeping schedule.
        let mut oldest = None;
        for profile in &self.profiles {
            let Ok(all) = jobs(&self.path, profile) else {
                continue;
            };
            for (key, job) in all {
                if (60..=2_592_000).contains(&job.seconds)
                    && key
                        .split_once('/')
                        .is_some_and(|(p, n)| valid(p) && valid(n))
                    && oldest.as_ref().is_none_or(|(next, _, _)| job.next < *next)
                {
                    oldest = Some((job.next, profile, key));
                }
            }
        }
        let Some((next, profile, key)) = oldest else {
            return 60;
        };
        if next > t {
            return (next - t).min(60);
        }
        let (project, name) = key.split_once('/').unwrap();
        let target = Target {
            instances: None,
            profile: profile.clone(),
            path: self.path.clone(),
            project: project.into(),
            name: name.into(),
        };
        self.engine.clear_review();
        self.storage
            .start(target, cli, "backup".into(), None, None, true);
        2
    }
    pub(super) fn storage_command(&mut self, req: Request, cli: Command) -> Result<Value> {
        if matches!(req.op, Op::Storageprogress) {
            let progress = if req.value.as_deref() == Some("foreground") {
                &self.storage.foreground
            } else {
                &self.storage.status
            };
            return Ok(progress.lock().unwrap().clone());
        }
        ensure!(
            !self.storage.busy() && !self.engine.busy(),
            "Wait for maintenance to finish"
        );
        let index = req.index.context("Select a connection")?;
        let profile = self.profiles.get(index).context("Unknown connection")?;
        if matches!(req.op, Op::Storageopen) {
            self.storage.clear();
            let live = &self
                .current
                .as_ref()
                .filter(|s| s.index == index && Some(s.revision) == req.revision)
                .context("Refresh the storage view")?
                .data;
            let name = req.instance.context("Choose a volume")?;
            let project = match profile {
                Profile::Fleet { project, .. } => {
                    ensure!(
                        live["storage"]["volumes"][&name]["vault"] == 1,
                        "Upgrade the cluster voters to use storage management"
                    );
                    project.clone()
                }
                Profile::Host { .. } => {
                    let p = req.project.context("Choose a project")?;
                    ensure!(
                        live["volume_rows"].as_array().is_some_and(|a| a
                            .iter()
                            .any(|r| r["project"] == p && r["name"] == name)),
                        "Volume missing"
                    );
                    p
                }
            };
            let target = Target {
                instances: Some(host::stamp(live, &project)),
                path: self.path.clone(),
                profile: profile.clone(),
                name,
                project,
            };
            let mut view = target.invoke(&cli, "list", None, None)?;
            let guard = view["guard"].take();
            ensure!(guard.is_string(), "Missing storage fence");
            let schedule = jobs(&self.path, profile)?
                .remove(&target.key())
                .unwrap_or_default();
            view["schedule"] = json!(schedule);
            view["revision_id"] = req.id.into();
            let directory = match profile {
                Profile::Fleet { .. } => target.dir().join("volumes").join(&target.name),
                Profile::Host { .. } => target.dir(),
            };
            view["directory"] = directory.to_string_lossy().into_owned().into();
            let result = view.clone();
            view["guard"] = guard;
            self.storage.review = Some(Review {
                target,
                index,
                id: req.id,
                view,
            });
            return Ok(result);
        }
        let review = self
            .storage
            .review
            .take()
            .context("Open the volume again")?;
        ensure!(review.target.profile == *profile, "Connection changed");
        review.authorize(&req)?;
        let op = req.value.unwrap();
        let target = review.target;
        if op == "schedule" {
            let mut all = jobs(&self.path, profile)?;
            let job = all.entry(target.key()).or_default();
            job.seconds = req.seconds.unwrap();
            job.next = if job.seconds == 0 { 0 } else { now() };
            let message = if job.seconds == 0 {
                "Scheduled backups paused. Existing backups are kept."
            } else {
                "Scheduled backups enabled. The first backup is due now."
            };
            save(&self.path, profile, &all)?;
            return Ok(json!({"busy":false,"message":message}));
        }
        self.current = None;
        self.upload = None;
        self.review = None;
        self.engine.clear_review();
        Ok(self.storage.start(
            target,
            cli,
            op,
            req.point,
            review.view["guard"].as_str().map(str::to_owned),
            false,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target(path: &Path) -> Target {
        Target {
            path: path.join("connections.json"),
            profile: Profile::Host {
                alias: "sample".into(),
            },
            project: "web".into(),
            name: "data".into(),
            instances: None,
        }
    }
    #[test]
    fn storage_review_rejects_unknown_damaged_and_unconfirmed_points() -> Result<()> {
        let mut review = Review {
            index: 2,
            id: 17,
            target: target(Path::new(".")),
            view: json!({"active":false,"snapshots":[{"version":"12"}],"backups":[{"id":"abc"},{"id":"def","damaged":true}]}),
        };
        let mut req: Request = serde_json::from_value(
            json!({"op":"storageapply","id":18,"index":2,"revision":17,"point":"s-12","value":"restore","confirm":"web/data"}),
        )?;
        review.authorize(&req)?;
        for point in ["s-13", "b-def", "b-../", "s-abc", "b-12"] {
            req.point = Some(point.into());
            assert!(review.authorize(&req).is_err());
        }
        req.point = Some("b-abc".into());
        review.authorize(&req)?;
        req.index = Some(1);
        assert!(review.authorize(&req).is_err());
        req.index = Some(2);
        req.revision = Some(16);
        assert!(review.authorize(&req).is_err());
        req.revision = Some(17);
        req.confirm = Some("web".into());
        assert!(review.authorize(&req).is_err());
        req.confirm = Some("web/data".into());
        review.view["active"] = true.into();
        assert!(review.authorize(&req).is_err());
        req.point = None;
        req.value = Some("stop".into());
        assert!(review.authorize(&req).is_err());
        req.confirm = Some("web".into());
        review.authorize(&req)?;
        req.value = Some("schedule".into());
        for (seconds, ok) in [
            (0, true),
            (59, false),
            (60, true),
            (2592000, true),
            (2592001, false),
        ] {
            req.seconds = Some(seconds);
            assert_eq!(review.authorize(&req).is_ok(), ok);
        }
        Ok(())
    }
    #[test]
    fn scheduler_honors_deadlines_and_invalidates_on_edits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let t = target(dir.path());
        let mut c = Connections::load(dir.path())?;
        c.register(t.profile.clone(), 1)?;
        let cli = || Command::new("unused");
        assert_eq!(c.maintain(cli()).as_secs(), 60);
        assert!(c.remaining().is_some());
        let job = Schedule {
            next: 121,
            seconds: 3600,
            ..Default::default()
        };
        save(&t.path, &t.profile, &Jobs::from([(t.key(), job)]))?;
        assert_eq!(c.run_backup(cli(), 1), 60);
        assert_eq!(c.run_backup(cli(), 100), 21);
        assert_eq!(c.run_backup(cli(), 120), 1);
        let review = Review {
            target: t.clone(),
            index: 0,
            id: 5,
            view: json!({}),
        };
        c.storage.review = Some(review);
        c.dispatch(serde_json::from_value(json!({"id":6,"op":"storageapply","index":0,"revision":5,"value":"schedule","seconds":0}))?,cli())?;
        assert!(c.remaining().is_none());
        assert_eq!(c.maintain(cli()).as_secs(), 60);
        c.register(
            Profile::Host {
                alias: "other".into(),
            },
            7,
        )?;
        assert!(c.remaining().is_none());
        Ok(())
    }
    #[test]
    #[ignore = "local filesystem timing sample, uses only an isolated profile"]
    fn idle_schedule_cost() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut c = Connections::load(dir.path())?;
        for i in 0..32 {
            let p = Profile::Host {
                alias: format!("test{i}"),
            };
            let job = Schedule {
                next: now() + 3600,
                seconds: 3600,
                ..Default::default()
            };
            save(&c.path, &p, &Jobs::from([("test/data".into(), job)]))?;
            c.profiles.push(p);
        }
        let scans = |c: &mut Connections, count| {
            let start = std::time::Instant::now();
            for _ in 0..count {
                assert_eq!(c.maintain(Command::new("unused")).as_secs(), 60);
            }
            start.elapsed()
        };
        scans(&mut c, 1);
        let mut sample = Vec::new();
        for _ in 0..21 {
            sample.push(scans(&mut c, 1));
        }
        sample.sort();
        let start = std::time::Instant::now();
        for _ in 0..10000 {
            assert!(std::hint::black_box(c.remaining()).is_some());
        }
        println!(
            "32 profiles, median full schedule scan {:?}, 10000 cached checks {:?}",
            sample[10],
            start.elapsed()
        );
        Ok(())
    }
    #[test]
    fn failed_scheduled_backup_preserves_last_success_and_retries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let t = target(dir.path());
        let key = t.key();
        let job = Schedule {
            seconds: 86400,
            success: 10,
            ..Default::default()
        };
        save(&t.path, &t.profile, &Jobs::from([(key.clone(), job)]))?;
        let start = now();
        t.record(&Err(anyhow::anyhow!("offline")), true)?;
        let read = || jobs(&t.path, &t.profile).unwrap().remove(&key).unwrap();
        let failed = read();
        assert_eq!(failed.success, 10);
        assert!(failed.result.contains("offline"));
        assert!((start + 300..=now() + 300).contains(&failed.next));
        t.record(&Ok(json!({"message":"verified"})), true)?;
        assert_eq!(read().next, read().success + 86400);
        let backup = t.dir().join("test.tgz");
        private(&t.dir())?;
        fs::write(&backup, b"preserve")?;
        forget(&t.path, &t.profile)?;
        assert!(jobs(&t.path, &t.profile)?.is_empty());
        assert_eq!(fs::read(backup)?, b"preserve");
        Ok(())
    }
}
