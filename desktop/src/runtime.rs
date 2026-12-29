//! Desktop-owned, per-connection Linux runtime upgrades. SSH delivers signed
//! bytes. Only the authenticated operator decides whether a voter may restart.
use super::*;
use operations::{base, payload};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

type Log = Arc<Mutex<Value>>;
type Cache = BTreeMap<(String, String), (String, Vec<u8>)>;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn version(s: &str) -> Result<[u32; 3]> {
    if s == "none" {
        return Ok([0; 3]);
    }
    let mut parts = s.split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        let p = parts.next().context("Invalid release number")?;
        *n = p.parse()?;
        ensure!(n.to_string() == p, "Invalid release number");
    }
    ensure!(parts.next().is_none(), "Invalid release number");
    Ok(numbers)
}
fn latest(cli: &Command) -> Result<String> {
    let value = String::from_utf8(payload(base(cli).arg("__locker_node_release"))?)?;
    let value = value.trim();
    ensure!(
        version(value)? >= [0, 2, 8],
        "This release predates node packages"
    );
    Ok(value.into())
}

#[derive(Clone, Debug, Serialize, PartialEq)]
struct Target {
    name: String,
    alias: String,
    #[serde(skip)]
    pin: String,
    #[serde(skip)]
    key: String,
    cpu: String,
    installed: String,
    previous: String,
    boot: String,
    owned: bool,
    /// A system package's copy. Its package manager updates it, not Desktop.
    packaged: bool,
    state: String,
}
impl Target {
    fn probe(name: &str, alias: &str, pin: &str, key: &str) -> Result<Self> {
        let reply = ssh::engine(alias, &["inspect", pin, key], vec![])?;
        Self::read(name, alias, pin, key, &reply)
    }
    /// One line from `inspect` in runtime.sh.
    fn read(name: &str, alias: &str, pin: &str, key: &str, reply: &str) -> Result<Self> {
        let words: Vec<_> = reply.split_whitespace().collect();
        let [cpu, installed, previous, boot, owned, state, source] = words.as_slice() else {
            bail!("Unexpected runtime inspection on {alias}")
        };
        ensure!(
            matches!(*cpu, "x86_64" | "aarch64"),
            "Unsupported CPU on {alias}"
        );
        ensure!(
            matches!(*boot, "off" | "on" | "unavailable")
                && matches!(*state, "host" | "legacy" | "drain" | "stopped")
                && matches!(*source, "own" | "package"),
            "Unexpected runtime status"
        );
        version(installed)?;
        version(previous)?;
        Ok(Self {
            name: name.into(),
            alias: alias.into(),
            pin: pin.into(),
            key: key.into(),
            cpu: cpu.to_string(),
            installed: installed.to_string(),
            previous: previous.to_string(),
            boot: boot.to_string(),
            owned: *owned == "yes",
            packaged: *source == "package",
            state: state.to_string(),
        })
    }
    fn inspect(&self) -> Result<Self> {
        Self::probe(&self.name, &self.alias, &self.pin, &self.key)
    }
    fn send(&self, op: &str, expected: &str, args: &[&str], body: Vec<u8>) -> Result<String> {
        let mut fields = vec![op, &self.pin, &self.key, expected];
        fields.extend_from_slice(args);
        ssh::engine(&self.alias, &fields, body).with_context(|| format!("{} · {op}", self.alias))
    }
    fn stage(&self, cli: &Command, release: &str, cache: &mut Cache) -> Result<String> {
        let k = (release.to_owned(), self.cpu.clone());
        if !cache.contains_key(&k) {
            let mut bytes = payload(base(cli).args([
                "__locker_node_release",
                "--arch",
                &self.cpu,
                "--release",
                release,
            ]))?;
            ensure!(
                bytes.len() > 65
                    && bytes[64] == b'\n'
                    && bytes[..64].iter().all(u8::is_ascii_hexdigit),
                "Invalid package response"
            );
            let archive = bytes.split_off(65);
            cache.insert(
                k.clone(),
                (String::from_utf8(bytes[..64].to_vec())?, archive),
            );
        }
        let (hash, archive) = &cache[&k];
        let reply = self.send("stage", &self.installed, &[release, hash], archive.clone())?;
        receipt(&self.alias, reply)
    }
}

/// What staging answered: the slot that holds the checked release, or the
/// one-time step the machine needs before any release passes its check there.
/// The step is text for the person, with a command to paste on the machine.
fn receipt(alias: &str, reply: String) -> Result<String> {
    if let Some(step) = reply.strip_prefix("apparmor\n") {
        bail!("{alias} · {step}")
    }
    ensure!(
        reply.len() == 13
            && reply.starts_with("slot.")
            && reply[5..].bytes().all(|c| c.is_ascii_alphanumeric()),
        "Invalid staging receipt"
    );
    Ok(reply)
}

/// A system package's copy that is behind the release. Its package manager
/// updates it, and until then Desktop changes no machine of the connection.
fn held(targets: &[Target], release: &str) -> Result<Option<String>> {
    let wanted = version(release)?;
    for t in targets {
        if t.packaged && version(&t.installed)? < wanted {
            return Ok(Some(format!(
                "Locker {} on {} came from a system package. Update it there with the package manager, then review again.",
                t.installed, t.name
            )));
        }
    }
    Ok(None)
}

pub(super) fn bootstrap(alias: &str, cli: &Command) -> Result<()> {
    let t = Target::probe(alias, alias, "host", "host")?;
    if t.installed == "none" {
        let release = latest(cli)?;
        ensure!(
            version(&release)? >= [0, 2, 9],
            "Select a release with node enrollment support"
        );
        let slot = t.stage(cli, &release, &mut Cache::new())?;
        t.send("activate", "none", &[&slot, &release], vec![])?;
        ensure!(
            t.inspect()?.installed == release,
            "Could not confirm installation"
        );
    }
    ensure!(
        t.installed == "none" || version(&t.installed)? >= [0, 2, 9],
        "Update Locker on {alias} from Remotes → Runtime before enrolling this node."
    );
    Ok(())
}

fn cluster(profile: &Profile, cli: &Command) -> Result<Value> {
    let mut cmd = base(cli);
    cmd.args(["fleet", "console", "--storage"]);
    profile.bind(&mut cmd)?;
    query(&mut cmd)
}

// Never lower replica requirements to make maintenance fit.
fn safe(view: &Value) -> Result<()> {
    let nodes = view["nodes"].as_array().context("No roster")?;
    let count = nodes.len();
    ensure!(
        count >= 3
            && view["voters"] == count
            && view["live_voters"] == count
            && count - 1 > count / 2
            && nodes.iter().all(|n| n["online"] == true
                && n["role"] == "voter"
                && n["pressure"] == false
                && n["integrity_alert"] == false),
        "All voters must be healthy and online. Check disk and integrity alerts."
    );
    ensure!(
        view["pending"] == false
            && matches!(view["phase"].as_str(), Some("active" | "idle"))
            && view["problem"].is_null(),
        "Wait for rollout, recovery or membership changes to finish."
    );
    let tasks = view["tasks"].as_array().context("No replica status")?;
    ensure!(
        tasks.iter().all(|t| t["ready"] == true),
        "Wait until every replica is ready."
    );
    for service in view["services"].as_array().context("No service status")? {
        let name = service["name"].as_str().context("Invalid service")?;
        ensure!(
            service["stateful"] == false,
            "{name} has a single volume writer. Schedule a maintenance window."
        );
        let owners: std::collections::BTreeSet<_> = tasks
            .iter()
            .filter(|t| t["service"] == name)
            .filter_map(|t| t["node"].as_str())
            .collect();
        ensure!(
            owners.len() >= 2
                && service["replicas"].as_u64().is_some_and(|v| v >= 2)
                && service["ready"] == service["replicas"],
            "Spread {name} across at least two ready nodes before upgrading."
        );
    }
    ensure!(
        view["volumes"] == 0 || view["storage"]["health"] == "healthy",
        "Storage must finish recovery first."
    );
    Ok(())
}
fn stamp(view: &Value) -> Value {
    json!([
        view["epoch"],
        view["deployment"],
        // Elections append no-op entries and advance the Raft index. Bind
        // to actual placements and identities instead of that transient index.
        view["tasks"].as_array().map(|tasks| tasks
            .iter()
            .map(|t| json!([t["service"], t["number"], t["node"], t["key"]]))
            .collect::<Vec<_>>()),
        view["nodes"].as_array().map(|rows| rows
            .iter()
            .map(|n| json!([n["name"], n["serial"], n["address"]]))
            .collect::<Vec<_>>())
    ])
}
#[derive(Clone)]
struct Plan {
    profile: Profile,
    release: String,
    targets: Vec<Target>,
    stamp: Value,
    block: Option<String>,
}
impl Plan {
    fn read(profile: &Profile, cli: &Command, release: String) -> Result<Self> {
        let mut plan = Plan {
            profile: profile.clone(),
            release,
            stamp: Value::Null,
            targets: vec![],
            block: None,
        };
        match profile {
            Profile::Host { alias } => plan
                .targets
                .push(Target::probe(alias, alias, "host", "host")?),
            Profile::Fleet { pin, managed, .. } => {
                let view = cluster(profile, cli)?;
                plan.stamp = stamp(&view);
                plan.block = safe(&view).err().map(|e| e.to_string());
                for n in view["nodes"].as_array().context("Invalid peers")? {
                    let name = n["name"].as_str().context("Invalid peer name")?;
                    let (alias, serial) = managed.get(name).with_context(|| {
                        format!("{name} needs a verified SSH binding. Use Start nodes with its original ticket.")
                    })?;
                    ensure!(
                        n["serial"] == *serial,
                        "Replaced identity for {name}. Reconnect first."
                    );
                    let target = Target::probe(name, alias, pin, &format!("{name}-{serial}"))?;
                    ensure!(
                        target.state != "stopped" && target.installed != "none",
                        "No running Desktop-managed voter on {alias}"
                    );
                    plan.targets.push(target);
                }
                plan.targets.sort_by_key(|t| view["leader"] == t.name);
            }
        }
        if plan.block.is_none() {
            plan.block = held(&plan.targets, &plan.release)?;
        }
        Ok(plan)
    }
    fn healthy(&self, cli: &Command) -> Result<()> {
        if matches!(self.profile, Profile::Host { .. }) {
            return Ok(());
        }
        let view = cluster(&self.profile, cli)?;
        ensure!(
            self.stamp == stamp(&view),
            "Cluster deployment or roster changed. Review again."
        );
        safe(&view)
    }
    fn may_restore(&self, cli: &Command, target: &Target) -> Result<()> {
        if matches!(self.profile, Profile::Host { .. }) {
            return Ok(());
        }
        let v = cluster(&self.profile, cli)?;
        ensure!(
            stamp(&v) == self.stamp && v["pending"] == false,
            "Deployment changed. Check the roster before recovery."
        );
        let others = v["nodes"]
            .as_array()
            .context("Missing voter health")?
            .iter()
            .filter(|n| n["name"] != target.name && n["role"] == "voter" && n["online"] == true)
            .count();
        ensure!(
            others as u64 > v["voters"].as_u64().context("Missing voter count")? / 2,
            "Restoring this voter would risk quorum."
        );
        for s in v["services"].as_array().context("Missing service status")? {
            ensure!(
                v["tasks"]
                    .as_array()
                    .context("Missing placement")?
                    .iter()
                    .any(|t| t["service"] == s["name"]
                        && t["node"] != target.name
                        && t["ready"] == true),
                "Restoring this voter could take the last ready replica offline."
            );
        }
        Ok(())
    }
    fn wait(&self, cli: &Command, target: &Target, wanted: &str) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(60);
        let mut good = 0;
        let fleet = matches!(self.profile, Profile::Fleet { .. });
        loop {
            let check = (|| -> Result<()> {
                self.healthy(cli)?;
                let current = target.inspect()?;
                ensure!(
                    current.installed == wanted && current.state != "stopped",
                    "Unexpected runtime on {}",
                    target.name
                );
                Ok(())
            })();
            match check {
                Ok(()) => {
                    good += 1;
                    if !fleet || good >= 3 {
                        return Ok(());
                    }
                }
                Err(err) => {
                    if !fleet || Instant::now() >= until {
                        return Err(err);
                    }
                    good = 0;
                }
            }
            ensure!(Instant::now() < until, "Cluster did not stabilize");
            std::thread::sleep(Duration::from_millis(1050));
        }
    }
    fn run(&self, cli: &Command, mode: &str, log: &Log) -> Result<()> {
        let update = |s: String| log.lock().unwrap()["message"] = s.into();
        let boot = matches!(mode, "boot" | "disable");
        ensure!(
            boot || self.block.is_none(),
            "{}",
            self.block.as_deref().unwrap_or_default()
        );
        let mut cache = Cache::new();
        let mut steps = vec![];
        let rollback = mode == "rollback";
        let mut guard = ssh::maintenance_lock(
            self.targets
                .iter()
                .min_by_key(|t| &t.name)
                .context("Empty roster")?
                .alias
                .as_str(),
        )?;
        for t in &self.targets {
            ensure!(t.inspect()? == *t, "{} changed. Review again.", t.name);
            if boot {
                if mode == "boot" {
                    ensure!(
                        t.boot != "unavailable" && t.installed != "none",
                        "Enable systemd user lingering and install Locker on {} first",
                        t.name
                    );
                }
                continue;
            }
            let wanted = if rollback { &t.previous } else { &self.release };
            if rollback {
                ensure!(
                    version(wanted)? < version(&t.installed)? && wanted != "none",
                    "No previous version on {}",
                    t.name
                );
            } else if version(wanted)? <= version(&t.installed)? {
                continue;
            }
            update(format!("Verifying and staging {wanted} · {}", t.name));
            let slot = t.stage(cli, wanted, &mut cache)?;
            steps.push((t, wanted, slot));
        }
        if boot {
            for t in &self.targets {
                update(format!("Configuring startup · {}", t.name));
                t.send(mode, &t.installed, &[], vec![])?;
                if mode == "boot" {
                    ensure!(
                        t.inspect()?.boot == "on",
                        "Startup unconfirmed on {}",
                        t.name
                    )
                }
            }
            return Ok(());
        }
        let mut done: Vec<(&Target, &String)> = vec![];
        let result = (|| -> Result<()> {
            for (i, (t, wanted, slot)) in steps.iter().enumerate() {
                guard.check()?;
                self.healthy(cli)?;
                ensure!(t.inspect()? == **t, "{} changed during staging", t.name);
                update(format!(
                    "Switching {} to {} · {} of {}",
                    t.name,
                    wanted,
                    i + 1,
                    steps.len()
                ));
                let reply = t.send("activate", &t.installed, &[slot, wanted], vec![]);
                if reply.is_err() && t.inspect()?.installed != wanted.as_str() {
                    reply?;
                }
                done.push((t, wanted));
                update(format!(
                    "Checking readiness · {} · {} of {}",
                    t.name,
                    i + 1,
                    steps.len()
                ));
                self.wait(cli, t, wanted)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            if done.is_empty() {
                return Err(e);
            }
            for (i, (t, wanted)) in done.into_iter().rev().enumerate() {
                ensure!(
                    t.installed != "none",
                    "{e:#}. Check the initial installation on {}",
                    t.name
                );
                guard.check()?;
                if i > 0 {
                    self.healthy(cli)
                        .context("Rollback paused to preserve availability")?;
                }
                self.may_restore(cli, t)
                    .context("Rollback paused to protect availability")?;
                update(format!("Restoring {} · {}", t.installed, t.name));
                t.send("restore", wanted, &[&t.installed], vec![])?;
                self.wait(cli, t, &t.installed).context(
                    "Previous version selected. Check cluster health before continuing.",
                )?;
            }
            bail!("{e:#}. Restored the previous release.")
        }
        Ok(())
    }
}

// Policies are scoped to the exact profile, including SSH bindings and voter
// serials. Replacing a voter requires a new opt-in.
#[derive(Serialize, Deserialize)]
struct Settings {
    profile: Profile,
    daily: bool,
    next: u64,
    result: String,
}
fn settings_file(path: &Path, p: &Profile) -> Result<PathBuf> {
    let name = match p {
        Profile::Fleet { pin, .. } => {
            ensure!(
                pin.len() == 43
                    && pin
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)),
                "Invalid operator"
            );
            format!("fleet-{pin}")
        }
        Profile::Host { alias } => {
            ssh::validate_alias(alias)?;
            format!("host-{alias}")
        }
    };
    Ok(path.with_file_name(format!("maintenance-{name}.json")))
}
pub(super) fn forget(path: &Path, p: &Profile) -> Result<()> {
    let file = settings_file(path, p)?;
    if file.try_exists()? {
        fs::remove_file(file)?
    }
    Ok(())
}
impl Settings {
    fn read(path: &Path, p: &Profile) -> Result<Self> {
        let file = settings_file(path, p)?;
        if file.try_exists()? {
            let s: Self = serde_json::from_slice(&fs::read(file)?)?;
            if &s.profile == p {
                return Ok(s);
            }
        }
        Ok(Self {
            profile: p.clone(),
            daily: false,
            next: 0,
            result: String::new(),
        })
    }
    fn save(&self, path: &Path) -> Result<()> {
        let file = settings_file(path, &self.profile)?;
        let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, serde_json::to_vec(self)?)?;
        fs::rename(tmp, file)?;
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Manager {
    review: Option<(usize, u64, Plan)>,
    status: Log,
}
impl Manager {
    pub(super) fn busy(&self) -> bool {
        self.status.lock().unwrap()["busy"] == true
    }
    pub(super) fn clear_review(&mut self) {
        self.review = None
    }
    fn start(
        &mut self,
        path: PathBuf,
        cli: Command,
        mut s: Settings,
        manual: Option<(Plan, String)>,
    ) -> Result<Value> {
        self.clear_review();
        let automatic = manual.is_none();
        let mode = manual.as_ref().map_or("update", |v| v.1.as_str());
        let daily = s.daily && mode != "rollback";
        // Persist the interlock first. If the app exits mid-switch, a human
        // must inspect the actual versions before another automatic attempt.
        s.daily = false;
        s.result = "Maintenance interrupted. Check each host before resuming daily updates.".into();
        s.save(&path)?;
        let label = s.profile.summary()["name"].clone();
        let log = self.status.clone();
        let running =
            json!({"busy":true,"target":label,"message":"Checking remote installations…"});
        *log.lock().unwrap() = running.clone();
        std::thread::spawn(move || {
            let mut preflight = automatic;
            let result = (|| -> Result<String> {
                let (plan, mode) = match manual {
                    Some(v) => v,
                    None => {
                        let release = latest(&cli)?;
                        let plan = Plan::read(&s.profile, &cli, release)?;
                        if plan
                            .targets
                            .iter()
                            .all(|t| version(&t.installed).ok() >= version(&plan.release).ok())
                        {
                            return Ok("All runtimes are current.".into());
                        }
                        (plan, "update".into())
                    }
                };
                if mode == "update" {
                    ensure!(
                        latest(&cli)? == plan.release,
                        "Release changed. Review the new version."
                    )
                }
                if automatic && let Some(reason) = &plan.block {
                    bail!("{reason}")
                }
                preflight = false;
                plan.run(&cli, &mode, &log)?;
                Ok(match mode.as_str() {
                    "rollback" => "Previous runtime restored. Daily updates paused.".into(),
                    "boot" => "Startup enabled for the next boot.".into(),
                    "disable" => "Automatic startup disabled.".into(),
                    _ => format!("Locker {} verified on all targets.", plan.release),
                })
            })();
            let mut failed = result.is_err();
            // Offline laptops and in-progress deployments must not cancel a
            // subscription. A failed switch still requires explicit review.
            let retry = preflight && failed && daily;
            s.next = now() + if retry { 3600 } else { 86400 };
            s.daily = daily && (!failed || retry);
            s.result = result.unwrap_or_else(|e| {
                let followup = if retry {
                    " Retrying in an hour."
                } else if daily {
                    " Daily updates paused."
                } else {
                    ""
                };
                format!("{e:#}{followup}")
            });
            if let Err(err) = s.save(&path) {
                failed = true;
                s.result.push_str(&format!(" Unable to save policy: {err}"));
            }
            *log.lock().unwrap() = json!({"busy":false,"failed":failed,"target":label,"automatic":automatic,"message":s.result});
        });
        Ok(running)
    }
}
impl Connections {
    // UI reads reuse a monotonic deadline. Schedule/profile edits invalidate
    // it immediately, and a periodic check picks up other Desktop processes.
    pub(in crate::bridge) fn remaining(&self) -> Option<std::time::Duration> {
        self.next_check?
            .checked_duration_since(std::time::Instant::now())
            .filter(|d| !d.is_zero())
    }
    pub(in crate::bridge) fn maintain(&mut self, cli: Command) -> std::time::Duration {
        let sleep = std::time::Duration::from_secs(self.next_job(cli));
        self.next_check = Some(std::time::Instant::now() + sleep);
        sleep
    }
    fn next_job(&mut self, cli: Command) -> u64 {
        if self.engine.busy() || self.storage.busy() {
            return 2;
        }
        let t = now();
        let mut delay = 60;
        for profile in &self.profiles {
            if let Ok(setting) = Settings::read(&self.path, profile)
                && setting.daily
            {
                if setting.next <= t {
                    self.storage.clear();
                    return if self
                        .engine
                        .start(self.path.clone(), cli, setting, None)
                        .is_ok()
                    {
                        2
                    } else {
                        60
                    };
                }
                delay = delay.min(setting.next - t);
            }
        }
        delay.min(self.run_backup(cli, t))
    }
    pub(super) fn runtime(&mut self, req: Request, cli: Command) -> Result<Value> {
        if matches!(req.op, Op::Runtimeprogress) {
            return Ok(self.engine.status.lock().unwrap().clone());
        }
        ensure!(!self.engine.busy(), "Remote maintenance is in progress");
        let index = req.index.context("Select a connection")?;
        let p = self.profiles.get(index).context("Unknown connection")?;
        let mut settings = Settings::read(&self.path, p)?;
        if matches!(req.op, Op::Runtimeplan) {
            ensure!(Some(self.list_id) == req.revision, "Reopen Remotes");
            self.engine.clear_review();
            let feed = latest(&cli);
            let error = feed.as_ref().err().map(|e| e.to_string());
            let plan = Plan::read(p, &cli, feed.unwrap_or_else(|_| "none".into()))?;
            let release = version(&plan.release)?;
            let update = plan
                .targets
                .iter()
                .any(|t| version(&t.installed).unwrap() < release);
            let rollback = plan.targets.iter().all(|t| {
                t.previous != "none"
                    && version(&t.previous).unwrap() < version(&t.installed).unwrap()
            });
            let mut summary = json!({"revision_id":req.id,"release":plan.release,"targets":plan.targets,"block":plan.block,"feedError":error,"update":update,"rollback":rollback,"daily":settings.daily,"last":settings.result,"next":settings.next});
            for t in summary["targets"].as_array_mut().unwrap() {
                t["upgrade"] = (t["packaged"] == false
                    && version(t["installed"].as_str().unwrap())? < release)
                    .into();
            }
            self.engine.review = Some((index, req.id, plan));
            return Ok(summary);
        }
        let (i, rev, plan) = self
            .engine
            .review
            .take()
            .context("Review remote installations first")?;
        ensure!(
            i == index && req.revision == Some(rev) && *p == plan.profile,
            "Stale runtime review"
        );
        let mode = req.value.context("Choose an action")?;
        match mode.as_str() {
            "daily" | "manual" => {
                settings.daily = mode == "daily";
                if settings.daily {
                    ensure!(
                        plan.block.is_none()
                            && plan.release != "none"
                            && plan.targets.iter().all(|t| t.installed != "none"),
                        "Install Locker and check the connection before enabling daily updates."
                    );
                    if let Some(t) = plan.targets.iter().find(|t| t.packaged) {
                        bail!(
                            "Locker on {} came from a system package, and its package manager updates it. Daily updates are for copies Desktop installed.",
                            t.name
                        )
                    }
                }
                settings.next = 0;
                settings.result = if settings.daily {
                    "Daily checks enabled.".into()
                } else {
                    "Daily checks paused.".into()
                };
                settings.save(&self.path)?;
                Ok(json!({"busy":false,"message":settings.result}))
            }
            "update" | "rollback" | "boot" | "disable" => {
                self.review = None;
                self.current = None;
                self.upload = None;
                self.engine
                    .start(self.path.clone(), cli, settings, Some((plan, mode)))
            }
            _ => bail!("Unknown maintenance action"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires isolated vm77 after bootable_voter and reboot, with private signed 0.2.10 fixture"]
    fn systemd_switch_and_restore() -> Result<()> {
        let lab = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Set disposable lab")?);
        let c = Connections::load(&lab.join("boot-profile"))?;
        let Profile::Fleet {
            pin,
            managed,
            project,
            ..
        } = &c.profiles[0]
        else {
            bail!("Expected test fleet")
        };
        ensure!(
            project == "crew76" && managed.len() == 1 && managed["atlas"].0 == "vm77",
            "Expected a single test process"
        );
        let key = format!("atlas-{}", managed["atlas"].1);
        let cli = Command::new(env::var_os("LOCKER_TEST_CLI").context("Set test CLI")?);
        let t = Target::probe("atlas", "vm77", pin, &key)?;
        ensure!(
            t.installed == "0.2.9" && t.boot == "on" && t.state == "legacy",
            "Reboot the test VM first"
        );
        let slot = t.stage(&cli, "0.2.10", &mut Cache::new())?;
        t.send("activate", &t.installed, &[&slot, "0.2.10"], vec![])?;
        let updated = t.inspect()?;
        ensure!(
            updated.installed == "0.2.10" && updated.state == "drain" && updated.boot == "on",
            "Activation failed"
        );
        t.send("restore", &updated.installed, &[&t.installed], vec![])?;
        ensure!(t.inspect()? == t, "Service restoration failed");
        Ok(())
    }

    fn healthy_cluster() -> Value {
        let nodes:Vec<_>=["a","b","c"].iter().map(|name| json!({
            "serial":1,"name":name,"role":"voter","online":true,"pressure":false,"integrity_alert":false
        })).collect();
        json!({
            "voters":3,"live_voters":3,"nodes":nodes,"pending":false,"phase":"active","volumes":0,
            "tasks":[{"node":"a","ready":true,"service":"web","number":1,"key":"a1"},
                     {"node":"b","ready":true,"service":"web","number":2,"key":"b2"}],
            "services":[{"name":"web","stateful":false,"replicas":2,"ready":2}],
            "epoch":2,"revision":4,"deployment":"web1"
        })
    }

    #[test]
    fn maintenance_requires_full_redundancy() {
        let healthy = healthy_cluster();
        safe(&healthy).unwrap();
        for (field, value) in [
            ("/live_voters", json!(2)),
            ("/nodes/0/online", json!(false)),
            ("/nodes/1/pressure", json!(true)),
            ("/nodes/2/integrity_alert", json!(true)),
            ("/nodes/1/role", json!("learner")),
            ("/phase", json!("rolling")),
            ("/pending", json!(true)),
            ("/volumes", json!(1)),
            ("/tasks/0/ready", json!(false)),
            ("/tasks/0/node", json!("b")),
            ("/services/0/replicas", json!(3)),
            ("/services/0/stateful", json!(true)),
        ] {
            let mut v = healthy.clone();
            *v.pointer_mut(field).unwrap() = value;
            assert!(safe(&v).is_err(), "{field}");
        }
    }

    #[test]
    fn reviews_survive_elections_but_bind_exact_targets() {
        let mut view = healthy_cluster();
        let previous = stamp(&view);
        view["revision"] = json!(5);
        view["leader"] = json!("c");
        assert_eq!(stamp(&view), previous);
        for key in [
            "/nodes/1/serial",
            "/nodes/1/address",
            "/tasks/0/key",
            "/tasks/0/node",
            "/deployment",
            "/epoch",
        ] {
            let mut v = view.clone();
            v["nodes"][1]["address"] = Value::Null;
            *v.pointer_mut(key).unwrap() = json!("new");
            assert_ne!(stamp(&v), previous);
        }
    }

    /// What runtime.sh answers when AppArmor refuses the staged release, for
    /// the account `pat` with user number 1000.
    const STEP: &str = "apparmor\nAppArmor on this machine does not let Locker make user namespaces yet, \
and Locker runs containers in them. Sign in to it as pat and paste this command once:\n\n  \
printf '%s\\n' 'abi <abi/4.0>,' 'profile locker-remote-1000 \
\"/home/pat/.locker/{engine,fleets/*/*/engine}/releases/*/locker{,-project,-images,-runtime-v1}\" \
flags=(unconfined) {' '  userns,' '}' | sudo tee /etc/apparmor.d/locker-remote-1000 > /dev/null \
&& sudo apparmor_parser -r /etc/apparmor.d/locker-remote-1000\n\nThen try again.";

    #[test]
    fn staging_answers_a_slot_or_the_step_the_machine_needs() {
        assert_eq!(
            receipt("web1", "slot.aB3dE5fG".into()).unwrap(),
            "slot.aB3dE5fG"
        );
        for invalid in [
            "",
            "slot.aB3dE5f",
            "slot.aB3dE5fG9",
            "slot.aB3d/5fG",
            "apparmor",
            "none",
        ] {
            let error = receipt("web1", invalid.into()).unwrap_err();
            assert_eq!(error.to_string(), "Invalid staging receipt", "{invalid}");
        }
        // The step reaches the person whole: the machine's name, then the text
        // with its command on a line of its own, as the window shows it.
        let told = format!("{:#}", receipt("web1", STEP.into()).unwrap_err());
        assert!(
            told.starts_with("web1 · AppArmor on this machine"),
            "{told}"
        );
        let parts: Vec<_> = told.split("\n\n").collect();
        assert_eq!(parts.len(), 3, "{told}");
        assert!(
            parts[1]
                .starts_with("  printf '%s\\n' 'abi <abi/4.0>,' 'profile locker-remote-1000 \"")
        );
        assert!(
            parts[1].ends_with("&& sudo apparmor_parser -r /etc/apparmor.d/locker-remote-1000")
        );
        assert!(!parts[1].contains('\n'));
        assert_eq!(parts[2], "Then try again.");
    }

    #[test]
    fn the_step_the_script_prints_needs_no_file_of_the_release() {
        let script = include_str!("runtime.sh").replace('\r', "");
        let (_, rest) = script.split_once("\nprofile() {\n").unwrap();
        let (step, _) = rest.split_once("\n}\n").unwrap();
        // One command, set apart by blank lines and indented, as STEP above.
        let command = step
            .lines()
            .find(|line| line.starts_with("  printf "))
            .expect("the command line");
        let at = step.find(command).unwrap();
        assert!(step[..at].ends_with("\n\n") && step[at + command.len()..].starts_with("\n\n"));
        assert_eq!(
            command,
            "  printf '%s\\n' 'abi <abi/4.0>,' 'profile ${file##*/} \
             \"$HOME/.locker/{engine,fleets/*/*/engine}/releases/*/locker{,-project,-images,-runtime-v1}\" \
             flags=(unconfined) {' '  userns,' '}' | sudo tee $file > /dev/null && sudo apparmor_parser -r $file"
        );
        assert!(step.contains("file=/etc/apparmor.d/locker-remote-$(id -u)\n"));
        // Nothing in it is the slot, which is gone by the time a person reads this,
        // and the release's own advice, which names the slot, is never passed on.
        assert!(
            !step.contains("$work") && !step.contains("slot") && !step.contains("locker apparmor")
        );
        assert!(script.contains("2>\"$work/.locker-check\""));
        assert!(script.contains("if refused \"$work/.locker-check\"; then profile; exit 0; fi"));
        // A home folder the command cannot carry gets the handbook, not a broken command.
        assert!(step.contains("case \"$HOME\" in *[!A-Za-z0-9/._+@-]*)"));
        // The profile names every program of a release, as `locker apparmor` does.
        let cli = include_str!("../../src/apparmor.rs");
        assert!(cli.contains(r#"const PROGRAMS: &str = "{,-project,-images,-runtime-v1}";"#));
        assert!(cli.contains(r#"abi <abi/4.0>,\nprofile {name} \"{programs}\" flags=(unconfined) {{\n  userns,\n}}\n"#));
        // Both folders Desktop stages into are under the two the profile names.
        assert!(script.contains("base=$HOME/.locker/engine\n"));
        assert!(script.contains("dir=$HOME/.locker/fleets/$pin/$key\n    root=$dir/engine\n"));
        assert!(script.contains("work=$(mktemp -d \"$root/releases/slot.XXXXXXXX\")"));
    }

    fn target(reply: &str) -> Result<Target> {
        Target::read("web1", "web1", "host", "host", reply)
    }

    #[test]
    fn inspection_says_when_a_package_manager_owns_the_copy() {
        let own = target("x86_64 0.2.23 0.2.22 on yes host own").unwrap();
        assert!(!own.packaged && own.owned && own.installed == "0.2.23");
        let packaged = target("aarch64 0.2.23 none off no host package").unwrap();
        assert!(packaged.packaged && packaged.previous == "none");
        assert_eq!(serde_json::to_value(&packaged).unwrap()["packaged"], true);
        for invalid in [
            // Six words are what the script printed before it told the two apart.
            "x86_64 0.2.23 none off no host",
            "x86_64 0.2.23 none off no host deb",
            "x86_64 0.2.23 none off no host own more",
        ] {
            assert!(target(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn a_packaged_copy_behind_the_release_holds_the_plan() {
        let own = target("x86_64 0.2.22 none off yes host own").unwrap();
        let mut packaged = target("x86_64 0.2.23 none off no host package").unwrap();
        packaged.name = "atlas".into();
        let both = [own.clone(), packaged.clone()];
        // Desktop updates its own copies. A package that is current is no obstacle.
        assert_eq!(held(&[own], "0.2.24").unwrap(), None);
        assert_eq!(held(&both, "0.2.23").unwrap(), None);
        assert_eq!(held(&both, "none").unwrap(), None);
        let reason = held(&both, "0.2.24").unwrap().unwrap();
        assert!(
            reason.starts_with("Locker 0.2.23 on atlas came from a system package."),
            "{reason}"
        );
        // The script refuses as well, whatever Desktop sends.
        let script = include_str!("runtime.sh");
        let guard = script.find("! packaged || fail ").unwrap();
        assert!(guard < script.find(r#"if [ "$op" = stage ]; then"#).unwrap());
        assert!(
            script
                .find(r#"if [ "$op" = boot ] || [ "$op" = disable ]; then"#)
                .unwrap()
                < guard
        );
    }

    #[test]
    fn exact_release_and_monotonic_order() {
        assert!(version("none").unwrap() < version("0.2.9").unwrap());
        assert!(version("0.2.9").unwrap() < version("0.2.10").unwrap());
        for invalid in [
            "1.2",
            "0.2.09",
            "0.02.8",
            "0.2.9/other",
            "0.0.1.2",
            "1.2.+3",
            "-1.0.0",
        ] {
            assert!(version(invalid).is_err());
        }
    }
}
