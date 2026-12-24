#[cfg(any(feature = "inputs", test))]
use anyhow::Context;
#[cfg(feature = "inputs")]
use anyhow::bail;
use anyhow::{Result, ensure};
#[cfg(feature = "inputs")]
use serde::Deserializer;
use serde::{Deserialize, Serialize};
use std::{fmt, time::Duration};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum Restart {
    #[default]
    No,
    Always,
    UnlessStopped,
    OnFailure(Option<u32>),
}

impl TryFrom<String> for Restart {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        match s.as_str() {
            "no" => Ok(Self::No),
            "always" => Ok(Self::Always),
            "unless-stopped" => Ok(Self::UnlessStopped),
            "on-failure" => Ok(Self::OnFailure(None)),
            _ => s
                .strip_prefix("on-failure:")
                .and_then(|n| n.parse().ok())
                .filter(|&n| n > 0)
                .map(|n| Self::OnFailure(Some(n)))
                .ok_or("expected no, always, unless-stopped, or on-failure[:positive retry count]"),
        }
    }
}
impl From<Restart> for String {
    fn from(policy: Restart) -> Self {
        match policy {
            Restart::No => "no".into(),
            Restart::Always => "always".into(),
            Restart::UnlessStopped => "unless-stopped".into(),
            Restart::OnFailure(None) => "on-failure".into(),
            Restart::OnFailure(Some(n)) => format!("on-failure:{n}"),
        }
    }
}
impl fmt::Display for Restart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from(*self))
    }
}
impl Restart {
    pub fn allows(self, success: bool, attempts: u32) -> bool {
        match self {
            Self::No => false,
            Self::Always | Self::UnlessStopped => true,
            Self::OnFailure(limit) => !success && limit.is_none_or(|n| attempts < n),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HealthCheck {
    pub command: Vec<String>,
    pub interval: Duration,
    pub timeout: Duration,
    pub retries: u32,
    pub start_period: Duration,
    pub start_interval: Duration,
}

#[cfg(feature = "inputs")]
#[derive(Deserialize)]
#[serde(untagged)]
enum Test {
    Shell(String),
    Args(Vec<String>),
}

#[cfg(feature = "inputs")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    test: Option<Test>,
    disable: Option<bool>,
    interval: Option<String>,
    timeout: Option<String>,
    retries: Option<u32>,
    start_period: Option<String>,
    start_interval: Option<String>,
}

#[cfg(feature = "inputs")]
pub(crate) fn deserialize_health<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<HealthCheck>, D::Error> {
    let Some(raw) = Option::<Input>::deserialize(d)? else {
        return Ok(None);
    };
    raw.normalize().map_err(serde::de::Error::custom)
}

#[cfg(feature = "inputs")]
impl Input {
    fn normalize(self) -> Result<Option<HealthCheck>> {
        if self.disable == Some(true) {
            ensure!(
                self.test.is_none(),
                "disabled healthcheck cannot specify test"
            );
            return Ok(None);
        }
        let shell = |s: String| vec!["/bin/sh".to_string(), "-c".to_string(), s];
        let command = match self.test.context("healthcheck needs an explicit test")? {
            Test::Shell(s) if !s.trim().is_empty() => shell(s),
            Test::Args(args) => match args.as_slice() {
                [kind] if kind == "NONE" => return Ok(None),
                [kind, cmd] if kind == "CMD-SHELL" && !cmd.trim().is_empty() => shell(cmd.clone()),
                [kind, cmd, ..] if kind == "CMD" && !cmd.is_empty() => args[1..].to_vec(),
                _ => bail!(
                    "expected healthcheck test [CMD, program, ...], [CMD-SHELL, script] or [NONE]"
                ),
            },
            _ => bail!("empty healthcheck"),
        };
        Ok(Some(HealthCheck {
            command,
            interval: duration(self.interval.as_deref().unwrap_or("30s"))?,
            timeout: duration(self.timeout.as_deref().unwrap_or("30s"))?,
            start_period: duration(self.start_period.as_deref().unwrap_or("0s"))?,
            start_interval: duration(self.start_interval.as_deref().unwrap_or("5s"))?,
            retries: self.retries.unwrap_or(3),
        }))
    }
}
impl HealthCheck {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.command.first().is_some_and(|s| !s.is_empty()),
            "empty healthcheck command"
        );
        ensure!(
            [
                self.interval,
                self.timeout,
                self.start_interval,
                self.start_period
            ]
            .into_iter()
            .all(|d| d <= Duration::from_secs(86400)),
            "healthcheck duration exceeds one day"
        );
        ensure!(self.retries > 0, "healthcheck retries must be positive");
        ensure!(
            [self.interval, self.timeout, self.start_interval]
                .into_iter()
                .all(|d| d >= Duration::from_millis(1)),
            "healthcheck timings must be at least 1ms"
        );
        ensure!(
            !self.command.iter().any(|s| s.contains('\0')),
            "NUL in healthcheck"
        );
        Ok(())
    }
}

// Compose accepts compound time spans, for example 1m30s or 0.5s.
#[cfg(any(feature = "inputs", test))]
fn duration(mut s: &str) -> Result<Duration> {
    ensure!(!s.is_empty(), "empty duration");
    let mut total = 0.0;
    while !s.is_empty() {
        let end = s
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .context("duration requires a unit")?;
        let n: f64 = s[..end].parse().context("invalid healthcheck duration")?;
        s = &s[end..];
        let (unit, factor) = [
            ("ms", 0.001),
            ("us", 1e-6),
            ("µs", 1e-6),
            ("ns", 1e-9),
            ("s", 1.),
            ("m", 60.),
            ("h", 3600.),
        ]
        .into_iter()
        .find(|(unit, _)| s.starts_with(unit))
        .context("invalid healthcheck duration unit")?;
        total += n * factor;
        s = &s[unit.len()..];
    }
    ensure!(total <= 86400.0, "healthcheck duration exceeds one day");
    Ok(Duration::from_secs_f64(total))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_retries_and_understands_compound_durations() {
        let policy = Restart::try_from("on-failure:2".to_owned()).unwrap();
        assert!(policy.allows(false, 1));
        assert!(!policy.allows(false, 2));
        assert!(!policy.allows(true, 0));
        assert_eq!(duration("1m2.5s").unwrap(), Duration::from_millis(62500));
        for bad in ["0", "-1s", "4x", "2d", ""] {
            assert!(duration(bad).is_err());
        }
    }
}
