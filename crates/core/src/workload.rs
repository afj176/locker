//! Canonical desired state. Only logical services cross the process boundary.
//! Recompile derived instances and ordering at each receiving boundary.
use super::{Project, Service, valid_name};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const VERSION: u16 = 1;

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub version: u16,
    pub name: String,
    pub services: BTreeMap<String, Service>,
}

impl Workload {
    pub fn new(name: &str, services: BTreeMap<String, Service>) -> Self {
        Self {
            version: VERSION,
            name: name.into(),
            services,
        }
    }

    pub(crate) fn validate_networks(&self, bridged: bool) -> Result<()> {
        if !bridged {
            let mut listeners = BTreeMap::new();
            for (name, spec) in &self.services {
                for port in &spec.ports {
                    if let Some(other) = listeners.insert(port.container, name)
                        && other != name
                    {
                        anyhow::bail!(
                            "[{other}] and [{name}] publish the same private port {} on the project network",
                            port.container
                        );
                    }
                }
            }
            return Ok(());
        }
        // The same alias may belong to two services on disjoint networks.
        // It becomes ambiguous only when a viewer can see both owners.
        let mut owners = BTreeMap::<&str, BTreeMap<&str, &str>>::new();
        for (name, spec) in &self.services {
            for (net, aliases) in &spec.networks {
                let members = owners.entry(net).or_default();
                for alias in std::iter::once(name).chain(aliases) {
                    if let Some(other) = members.insert(alias, name) {
                        ensure!(other == name, "ambiguous network alias {alias} on {net}");
                    }
                }
            }
        }
        for (viewer, spec) in &self.services {
            if spec.networks.len() < 2 {
                continue;
            }
            let mut visible = BTreeMap::new();
            for net in spec.networks.keys() {
                for (&alias, &owner) in &owners[net.as_str()] {
                    if let Some(other) = visible.insert(alias, owner) {
                        ensure!(
                            other == owner,
                            "ambiguous network alias {alias} visible to {viewer}"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn expand(&self) -> Result<Option<BTreeMap<String, Service>>> {
        if self.services.values().all(|s| !s.pooled()) {
            return Ok(None);
        }
        let mut groups = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for (name, spec) in &self.services {
            let mut group = Vec::new();
            for i in 1..=spec.replicas {
                let instance = if !spec.pooled() {
                    name.clone()
                } else {
                    format!("{name}-{i}")
                };
                ensure!(valid_name(&instance), "replica name too long [{instance}]");
                ensure!(
                    seen.insert(instance.clone())
                        && (instance == *name || !self.services.contains_key(&instance)),
                    "replica name collision [{instance}]"
                );
                group.push(instance);
            }
            groups.insert(name, group);
        }
        for service in self.services.values() {
            for alias in service.networks.values().flatten() {
                ensure!(
                    !seen.contains(alias) || self.services.contains_key(alias),
                    "network alias collides with replica [{alias}]"
                );
            }
        }
        let mut expanded = BTreeMap::new();
        let mut edges = 0usize;
        for (name, spec) in &self.services {
            let dependencies = spec
                .after
                .iter()
                .map(|dep| groups[dep].len())
                .sum::<usize>();
            edges += dependencies * groups[name].len();
            ensure!(edges <= 1_000_000, "replica dependency graph is too large");
            for instance in &groups[name] {
                let mut item = spec.clone();
                item.alias = (instance != name).then(|| name.clone());
                item.after = spec
                    .after
                    .iter()
                    .flat_map(|dep| groups[dep].iter().cloned())
                    .collect();
                item.wait_healthy = spec
                    .wait_healthy
                    .iter()
                    .flat_map(|dep| groups[dep].iter().cloned())
                    .collect();
                item.wait_completed = spec
                    .wait_completed
                    .iter()
                    .flat_map(|dep| groups[dep].iter().cloned())
                    .collect();
                expanded.insert(instance.clone(), item);
            }
        }
        Ok(Some(expanded))
    }
}

impl Serialize for Project {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.workload().serialize(serializer)
    }
}

/// Private transport containing values needed at launch. Never print it as a plan.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    #[serde(rename = "workload")]
    pub project: Project,
    pub bind_root: Option<String>,
    pub files: BTreeMap<String, String>,
}

impl Bundle {
    pub fn validate(&self) -> Result<()> {
        let expected: BTreeSet<_> = self
            .project
            .workload()
            .services
            .values()
            .flat_map(|s| &s.files)
            .collect();
        ensure!(
            expected.into_iter().eq(self.files.keys()),
            "project file payload does not match workload"
        );
        ensure!(
            self.project.has_binds() == self.bind_root.is_some(),
            "project bind root does not match workload"
        );
        Ok(())
    }
}
