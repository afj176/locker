//! The demo machine: a sample Linux host inside the app, for looking around
//! Locker Remote without a machine that runs Locker. The stores' reviewers
//! reach every screen this way.
//!
//! A machine saved at [`ADDRESS`] is answered here. The core opens no socket
//! for it and looks no name up. `ssh.rs` hands its command lines to
//! [`Machine::locker`], which replies as the real `locker` command does: with
//! standard output, standard error and an exit code. Everything above that
//! line runs unchanged, from the checks in `host.rs` to the screens.
//!
//! The sample data lives in memory. It starts over when the app does, and
//! when the demo machine is added again.
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

/// Reserved so that no name server answers for it (RFC 6761). A build of the
/// app without the demo could only fail to find it.
pub const ADDRESS: &str = "demo.invalid";
pub const NAME: &str = "Demo machine";
pub const USER: &str = "deploy";
pub const PORT: u16 = 22;
/// The host key the demo machine shows before it is saved. Only this public
/// half exists.
pub const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEB4kZd0kbOxlPsQaftWBpaFqlAV0x08hQKIFjd6nKg6 locker-remote-demo";

/// Whether a machine at this address is the demo.
pub fn is(address: &str) -> bool {
    address.eq_ignore_ascii_case(ADDRESS)
}

/// What runs in a service and what it writes to its log: as it starts, while
/// it runs and as it stops. `{iso}` and the other marks become the time.
struct Software {
    image: &'static str,
    /// With a health check a service reports healthy or unhealthy, never running.
    checked: bool,
    megabytes: u64,
    tasks: u32,
    boot: &'static [&'static str],
    work: &'static [&'static str],
    quit: &'static str,
}

static NGINX: Software = Software {
    image: "nginx:1.29",
    checked: true,
    megabytes: 7,
    tasks: 5,
    boot: &[
        "{ngx} [notice] 1#1: nginx/1.29.0",
        "{ngx} [notice] 1#1: start worker processes",
    ],
    work: &[
        r#"10.89.0.1 - - [{clf}] "GET / HTTP/1.1" 200 6142"#,
        r#"10.89.0.1 - - [{clf}] "GET /products/42 HTTP/1.1" 200 3310"#,
        r#"10.89.0.1 - - [{clf}] "GET /assets/app.css HTTP/1.1" 304 0"#,
    ],
    quit: "{ngx} [notice] 1#1: signal 15 (SIGTERM) received, exiting",
};

static API: Software = Software {
    image: "node:24-alpine",
    checked: true,
    megabytes: 96,
    tasks: 11,
    boot: &[
        "{iso} info  shop-api 2.4.1 starting",
        "{iso} info  connected to postgres at db:5432",
        "{iso} info  connected to redis at cache:6379",
        "{iso} info  listening on :3000",
    ],
    work: &[
        "{iso} info  GET /api/products 200 14ms",
        "{iso} info  POST /api/orders 201 38ms",
        "{iso} info  GET /api/cart 200 6ms",
        "{iso} info  GET /healthz 200 1ms",
    ],
    quit: "{iso} info  SIGTERM received, closing connections",
};

static WORKER: Software = Software {
    image: "node:24-alpine",
    checked: true,
    megabytes: 71,
    tasks: 9,
    boot: &[
        "{iso} info  shop-worker 2.4.1 starting",
        "{iso} info  connected to redis at cache:6379",
        "{iso} info  waiting for jobs",
    ],
    work: &[
        "{iso} info  job send-receipt done in 212ms",
        "{iso} info  job resize-image done in 840ms",
    ],
    quit: "{iso} info  SIGTERM received, finishing jobs",
};

static POSTGRES: Software = Software {
    image: "postgres:17",
    checked: true,
    megabytes: 54,
    tasks: 8,
    boot: &[
        "{utc}.{ms} UTC [1] LOG:  starting PostgreSQL 17.2 on x86_64-pc-linux-musl, 64-bit",
        r#"{utc}.{ms} UTC [1] LOG:  listening on IPv4 address "0.0.0.0", port 5432"#,
        "{utc}.{ms} UTC [1] LOG:  database system is ready to accept connections",
    ],
    work: &[
        "{utc}.{ms} UTC [27] LOG:  checkpoint starting: time",
        "{utc}.{ms} UTC [27] LOG:  checkpoint complete: wrote 44 buffers (0.3%)",
    ],
    quit: "{utc}.{ms} UTC [1] LOG:  received fast shutdown request",
};

static REDIS: Software = Software {
    image: "redis:8",
    checked: false,
    megabytes: 9,
    tasks: 6,
    boot: &[
        "1:M {redis} * Running mode=standalone, port=6379.",
        "1:M {redis} * Ready to accept connections tcp",
    ],
    work: &[
        "1:M {redis} * 100 changes in 300 seconds. Saving...",
        "1:M {redis} * Background saving terminated with success",
    ],
    quit: "1:signal-handler {redis} # Received SIGTERM scheduling shutdown...",
};

static MARIADB: Software = Software {
    image: "mariadb:11",
    checked: false,
    megabytes: 88,
    tasks: 12,
    boot: &[
        "{utc} 0 [Note] Starting MariaDB 11.8.2-MariaDB-ubu2404 as process 1",
        "{utc} 0 [Note] InnoDB: Buffer pool(s) load completed",
        "{utc} 0 [Note] mariadbd: ready for connections.",
    ],
    // A quiet database: nothing between starting and stopping.
    work: &[],
    quit: "{utc} 0 [Note] mariadbd (initiated by: unknown): Normal shutdown",
};

static GHOST: Software = Software {
    image: "ghost:6-alpine",
    checked: false,
    megabytes: 142,
    tasks: 11,
    boot: &[
        "[{utc}] INFO Ghost is running in production...",
        "[{utc}] INFO Your site is now available on http://localhost:2368/",
        "[{utc}] INFO Ghost booted in 1.842s",
    ],
    work: &[
        r#"[{utc}] INFO "GET /" 200 28ms"#,
        r#"[{utc}] INFO "GET /rss/" 200 11ms"#,
        r#"[{utc}] INFO "GET /ghost/api/content/posts/" 200 19ms"#,
    ],
    quit: "[{utc}] WARN Ghost is shutting down",
};

static REPORTS: Software = Software {
    image: "python:3.14-slim",
    checked: false,
    megabytes: 38,
    tasks: 3,
    boot: &[
        "{iso} INFO reports 1.3.0 starting",
        "{iso} INFO schedule: every day at 06:00 UTC",
    ],
    work: &["{iso} INFO nothing due, sleeping"],
    quit: "{iso} INFO SIGTERM received, stopping",
};

/// One service as the demo machine first shows it.
struct Sample {
    project: &'static str,
    name: &'static str,
    runs: &'static Software,
    state: &'static str,
    /// Seconds since it last started.
    age: u64,
    /// What it wrote after starting: seconds ago, and the line.
    since: &'static [(u64, &'static str)],
}

/// Three projects, in the order the real command lists them: by project, then
/// by instance name. One service is unhealthy and one is stopped, so there is
/// something to restart and something to start.
static SERVICES: [Sample; 9] = [
    Sample {
        project: "blog",
        name: "db",
        runs: &MARIADB,
        state: "running",
        age: 961_340,
        since: &[],
    },
    Sample {
        project: "blog",
        name: "site",
        runs: &GHOST,
        state: "running",
        age: 961_322,
        since: &[],
    },
    Sample {
        project: "reports",
        name: "nightly",
        runs: &REPORTS,
        state: "stopped",
        age: 266_500,
        since: &[
            (207_480, "{iso} INFO report written: 1284 orders, 3 pages"),
            (121_080, "{iso} INFO report written: 1317 orders, 3 pages"),
            (7_260, "{iso} INFO SIGTERM received, stopping"),
        ],
    },
    Sample {
        project: "shop",
        name: "api",
        runs: &API,
        state: "healthy",
        age: 277_210,
        since: &[],
    },
    Sample {
        project: "shop",
        name: "cache",
        runs: &REDIS,
        state: "running",
        age: 277_236,
        since: &[],
    },
    Sample {
        project: "shop",
        name: "db",
        runs: &POSTGRES,
        state: "healthy",
        age: 277_240,
        since: &[],
    },
    // Two replicas of one service.
    Sample {
        project: "shop",
        name: "web-1",
        runs: &NGINX,
        state: "healthy",
        age: 277_198,
        since: &[],
    },
    Sample {
        project: "shop",
        name: "web-2",
        runs: &NGINX,
        state: "healthy",
        age: 277_198,
        since: &[],
    },
    // Lost its queue a while ago. A restart brings it back.
    Sample {
        project: "shop",
        name: "worker",
        runs: &WORKER,
        state: "unhealthy",
        age: 277_204,
        since: &[
            (1_322, "{iso} info  job send-receipt done in 198ms"),
            (1_290, "{iso} warn  queue connection lost: read ECONNRESET"),
            (
                1_260,
                "{iso} error health check failed: queue not connected",
            ),
            (660, "{iso} error health check failed: queue not connected"),
            (60, "{iso} error health check failed: queue not connected"),
        ],
    },
];

/// Named volumes, as project and name. One belongs to no listed service.
const VOLUMES: [(&str, &str); 5] = [
    ("blog", "content"),
    ("blog", "db"),
    ("reports", "archive"),
    ("shop", "pgdata"),
    ("shop", "uploads"),
];

/// A log keeps its newest lines, like the tail the real command prints.
const KEEP: usize = 80;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Put a moment, in seconds since 1970, in place of each time mark in a log
/// line. The marks are the forms the sample programs print the time in.
fn stamp(line: &str, at: u64) -> String {
    let (h, m, s) = (at / 3600 % 24, at / 60 % 60, at % 60);
    // Days since 1970 to a date in the Gregorian calendar, by counting from
    // 1 March 0000 in whole 400-year cycles.
    let day = at / 86_400 + 719_468;
    let (era, of_era) = (day / 146_097, day % 146_097);
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march = (5 * of_year + 2) / 153;
    let d = of_year - (153 * march + 2) / 5 + 1;
    let mo = if march < 10 { march + 3 } else { march - 9 };
    let y = year_of_era + era * 400 + u64::from(mo <= 2);
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][mo as usize - 1];
    // No clock here is that fine. The digits only have to look measured.
    let ms = at.wrapping_mul(7_919) % 1_000;
    line.replace(
        "{iso}",
        &format!("{y}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z"),
    )
    .replace("{utc}", &format!("{y}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}"))
    .replace("{ngx}", &format!("{y}/{mo:02}/{d:02} {h:02}:{m:02}:{s:02}"))
    .replace(
        "{clf}",
        &format!("{d:02}/{month}/{y}:{h:02}:{m:02}:{s:02} +0000"),
    )
    .replace(
        "{redis}",
        &format!("{d:02} {month} {y} {h:02}:{m:02}:{s:02}.{ms:03}"),
    )
    .replace("{ms}", &format!("{ms:03}"))
}

/// One instance, as the supervisor on a real machine keeps it.
struct Slot {
    sample: &'static Sample,
    state: &'static str,
    pid: Option<u32>,
    /// The folder name the real supervisor gives each launch. The core holds
    /// it back from the apps and uses it to tell one launch from the next.
    tools: Option<String>,
    restarts: u32,
    log: Vec<String>,
}

impl Slot {
    fn write(&mut self, line: &str, at: u64) {
        if self.log.len() == KEEP {
            self.log.remove(0);
        }
        self.log.push(stamp(line, at) + "\n");
    }

    /// A new process. The demo skips the moment a real service spends
    /// starting, so the list read after an action shows where it settles.
    fn launch(&mut self, serial: u32, at: u64) {
        self.tools = Some(format!("desk-{serial:024}"));
        self.pid = Some(1_100 + 137 * serial);
        self.state = if self.sample.runs.checked {
            "healthy"
        } else {
            "running"
        };
        for line in self.sample.runs.boot {
            self.write(line, at);
        }
    }

    fn halt(&mut self) {
        self.tools = None;
        self.pid = None;
        self.state = "stopped";
    }

    fn up(&self) -> bool {
        matches!(self.state, "running" | "healthy")
    }

    /// The fields the phone reads, named as the real supervisor names them.
    fn row(&self, index: usize, reads: u64) -> Value {
        let size = self.sample.runs.megabytes * 1_048_576;
        // Up to a few percent more from one read to the next, so a refresh shows life.
        let drift = size / 512 * ((reads * 5 + index as u64 * 3) % 16);
        json!({
            "name": self.sample.name, "image": self.sample.runs.image, "state": self.state,
            "pid": self.pid, "restarts": self.restarts, "tools": self.tools,
            // The control group outlives a stop and then counts nothing.
            "memory_bytes": if self.pid.is_some() { size + drift } else { 0 },
            "tasks": if self.pid.is_some() { self.sample.runs.tasks } else { 0 },
        })
    }
}

pub struct Machine {
    slots: Vec<Slot>,
    launches: u32,
    reads: u64,
}

impl Default for Machine {
    fn default() -> Self {
        Self::new()
    }
}

impl Machine {
    /// The sample machine as it first shows, with its logs dated back from now.
    pub fn new() -> Self {
        let now = now();
        let mut machine = Self {
            slots: vec![],
            launches: 0,
            reads: 0,
        };
        for sample in &SERVICES {
            let mut slot = Slot {
                sample,
                state: "stopped",
                pid: None,
                tools: None,
                restarts: 0,
                log: vec![],
            };
            machine.launches += 1;
            slot.launch(machine.launches, now.saturating_sub(sample.age));
            for (ago, line) in sample.since {
                slot.write(line, now.saturating_sub(*ago));
            }
            match sample.state {
                "stopped" => slot.halt(),
                state => slot.state = state,
            }
            // A service in good health has been busy in the last few minutes.
            let work = if slot.up() { sample.runs.work } else { &[] };
            for (turn, line) in work.iter().enumerate() {
                slot.write(line, now.saturating_sub((work.len() - turn) as u64 * 47));
            }
            machine.slots.push(slot);
        }
        machine
    }

    /// `locker local list`: every project with its instances, the volumes and
    /// the images.
    fn list(&mut self) -> Value {
        self.reads += 1;
        let mut projects: Vec<Value> = vec![];
        let mut images: Vec<Value> = vec![];
        for (index, slot) in self.slots.iter().enumerate() {
            let project = slot.sample.project;
            if projects
                .last()
                .is_none_or(|last| last["project"] != project)
            {
                projects.push(json!({"version":1,"project":project,"active":true,"instances":[]}));
            }
            if let Some(Value::Array(rows)) = projects.last_mut().map(|last| &mut last["instances"])
            {
                rows.push(slot.row(index, self.reads));
            }
            let image = json!({"name":format!("docker.io/library/{}", slot.sample.runs.image)});
            if !images.contains(&image) {
                images.push(image);
            }
        }
        let volumes: Vec<Value> = VOLUMES
            .iter()
            .zip(131..)
            .map(|((project, name), serial)| {
                json!({"project":project,"name":name,"id":format!("64769-{serial}-1766700000-0")})
            })
            .collect();
        json!({"version":1,"projects":projects,"volumes":volumes,"images":images,"files":[]})
    }

    /// `locker inspect -p PROJECT --logs`. Time has passed since the last
    /// look, so each service in good health has written one more line.
    fn inspect(&mut self, project: &str) -> Value {
        self.reads += 1;
        let (now, reads) = (now(), self.reads);
        let mut rows = vec![];
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.sample.project != project {
                continue;
            }
            let work = slot.sample.runs.work;
            if slot.up() && !work.is_empty() {
                slot.write(work[(reads as usize + index) % work.len()], now);
            }
            let mut row = slot.row(index, reads);
            let text = slot.log.concat();
            row["log_end"] = text.len().into();
            row["log"] = text.into();
            rows.push(row);
        }
        json!({"version":1,"project":project,"active":!rows.is_empty(),"instances":rows})
    }

    /// `locker service ACTION INSTANCE -p PROJECT`, with the real
    /// supervisor's refusals.
    fn service(&mut self, action: &str, name: &str, project: &str) -> Result<String, &'static str> {
        if !self.slots.iter().any(|slot| slot.sample.project == project) {
            return Err("no local supervisor: No such file or directory (os error 2)");
        }
        let serial = self.launches + 1;
        let slot = self
            .slots
            .iter_mut()
            .find(|slot| slot.sample.project == project && slot.sample.name == name)
            .ok_or("unknown local instance")?;
        if action == "start" && slot.pid.is_some() {
            return Err("instance is already running");
        }
        let now = now();
        if slot.pid.is_some() {
            slot.write(slot.sample.runs.quit, now);
        }
        slot.halt();
        if action != "stop" {
            slot.launch(serial, now);
            slot.restarts += 1;
            self.launches = serial;
        }
        Ok(format!("{name}: {}\n", slot.state))
    }

    /// One Locker command line, answered as the real command answers it:
    /// standard output, standard error and the exit code.
    pub fn locker(&mut self, args: &[&str]) -> (Vec<u8>, String, u32) {
        let printed = |reply: Value| (format!("{reply}\n").into_bytes(), String::new(), 0);
        match args {
            ["local", "list"] => printed(self.list()),
            ["inspect", "-p", project, "--logs"] => printed(self.inspect(project)),
            [
                "service",
                action @ ("start" | "stop" | "restart"),
                name,
                "-p",
                project,
            ] => match self.service(action, name, project) {
                Ok(told) => (told.into_bytes(), String::new(), 0),
                // Every failure of the command itself is exit 125 with one line.
                Err(error) => (vec![], format!("locker: {error}\n"), 125),
            },
            // The argument parser's own exit code.
            _ => (vec![], "error: unrecognized subcommand\n".into(), 2),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(machine: &mut Machine, args: &[&str]) -> Value {
        let (out, err, code) = machine.locker(args);
        assert_eq!((err.as_str(), code), ("", 0), "{args:?}");
        assert_eq!(out.last(), Some(&b'\n'));
        serde_json::from_slice(&out).unwrap()
    }

    #[test]
    fn dates_log_lines_in_each_form() {
        // Friday 29 February 2024, 12:34:56 UTC, and the last second of 2025.
        let leap = 1_709_210_096;
        assert_eq!(stamp("{iso} up", leap), "2024-02-29T12:34:56Z up");
        assert_eq!(stamp("[{utc}]", leap), "[2024-02-29 12:34:56]");
        assert_eq!(stamp("{ngx}", leap), "2024/02/29 12:34:56");
        assert_eq!(stamp("[{clf}]", leap), "[29/Feb/2024:12:34:56 +0000]");
        assert!(stamp("{redis}", leap).starts_with("29 Feb 2024 12:34:56."));
        assert_eq!(stamp("{iso}", 1_767_225_599), "2025-12-31T23:59:59Z");
        assert_eq!(stamp("{iso}", 1_767_225_600), "2026-01-01T00:00:00Z");
        assert_eq!(stamp("{iso}", 0), "1970-01-01T00:00:00Z");
        assert_eq!(
            stamp("{utc}.{ms}", 1).len(),
            "1970-01-01 00:00:01.919".len()
        );
        assert_eq!(stamp("no mark", leap), "no mark");
    }

    #[test]
    fn lists_what_the_real_command_lists() {
        let mut machine = Machine::new();
        let list = reply(&mut machine, &["local", "list"]);
        assert_eq!(list["version"], 1);
        let projects = list["projects"].as_array().unwrap();
        let names: Vec<_> = projects
            .iter()
            .map(|p| p["project"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["blog", "reports", "shop"]);
        let rows: Vec<&Value> = projects
            .iter()
            .flat_map(|p| p["instances"].as_array().unwrap())
            .collect();
        assert_eq!(rows.len(), SERVICES.len());
        for row in &rows {
            // A process, a launch folder, memory and tasks go together.
            let live = row["state"] != "stopped";
            assert_eq!(row["pid"].is_u64(), live, "{row}");
            assert_eq!(row["tools"].is_string(), live, "{row}");
            assert_eq!(row["memory_bytes"].as_u64().unwrap() > 0, live, "{row}");
            assert_eq!(row["tasks"].as_u64().unwrap() > 0, live, "{row}");
            assert_eq!(row["restarts"], 0);
        }
        let states: Vec<_> = rows
            .iter()
            .map(|row| row["state"].as_str().unwrap())
            .collect();
        assert!(states.contains(&"unhealthy") && states.contains(&"stopped"));
        assert_eq!(list["images"].as_array().unwrap().len(), 7);
        assert_eq!(list["volumes"].as_array().unwrap().len(), VOLUMES.len());
        // Memory moves a little between reads. Nothing a write is checked against does.
        let again = reply(&mut machine, &["local", "list"]);
        assert_ne!(list, again);
        for (before, after) in rows.iter().zip(
            again["projects"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|p| p["instances"].as_array().unwrap()),
        ) {
            for key in ["name", "pid", "tools", "image", "state", "restarts"] {
                assert_eq!(before[key], after[key]);
            }
        }
    }

    #[test]
    fn refuses_what_the_real_supervisor_refuses() {
        let mut machine = Machine::new();
        let told = |machine: &mut Machine, args: &[&str]| {
            let (out, err, code) = machine.locker(args);
            (String::from_utf8(out).unwrap(), err, code)
        };
        assert_eq!(
            told(&mut machine, &["service", "start", "api", "-p", "shop"]),
            (
                String::new(),
                "locker: instance is already running\n".into(),
                125
            )
        );
        assert_eq!(
            told(&mut machine, &["service", "stop", "api", "-p", "elsewhere"]).2,
            125
        );
        assert_eq!(
            told(&mut machine, &["service", "stop", "nobody", "-p", "shop"]).1,
            "locker: unknown local instance\n"
        );
        assert_eq!(
            told(&mut machine, &["service", "pause", "api", "-p", "shop"]).2,
            2
        );
        assert_eq!(told(&mut machine, &["down"]).2, 2);
        // A project nobody started is an empty, successful reply.
        let idle = reply(&mut machine, &["inspect", "-p", "elsewhere", "--logs"]);
        assert_eq!(
            (&idle["active"], &idle["instances"]),
            (&json!(false), &json!([]))
        );

        assert_eq!(
            told(&mut machine, &["service", "stop", "api", "-p", "shop"]),
            ("api: stopped\n".into(), String::new(), 0)
        );
        // Stopping what is stopped is not an error on a real machine either.
        assert_eq!(
            told(&mut machine, &["service", "stop", "api", "-p", "shop"]).2,
            0
        );
        assert_eq!(
            told(&mut machine, &["service", "start", "api", "-p", "shop"]).0,
            "api: healthy\n"
        );
        assert_eq!(
            told(&mut machine, &["service", "restart", "cache", "-p", "shop"]).0,
            "cache: running\n"
        );
    }

    #[test]
    fn a_log_keeps_its_newest_lines() {
        let mut machine = Machine::new();
        for _ in 0..KEEP * 2 {
            for project in ["blog", "reports", "shop"] {
                machine.inspect(project);
            }
        }
        let log = |project: &str, name: &str| {
            let mut slots = machine.slots.iter();
            let found =
                slots.find(|slot| (slot.sample.project, slot.sample.name) == (project, name));
            found.unwrap().log.clone()
        };
        let web = log("shop", "web-1");
        assert_eq!(web.len(), KEEP);
        assert!(
            web.iter()
                .all(|line| line.contains("GET ") && line.ends_with('\n'))
        );
        // The stopped service and the quiet database wrote nothing more.
        assert_eq!(
            (log("reports", "nightly").len(), log("blog", "db").len()),
            (5, 3)
        );
        // The unhealthy one stays at its last complaint until it is restarted.
        assert!(
            log("shop", "worker")
                .last()
                .unwrap()
                .contains("health check failed")
        );
    }
}
