//! Local Linux containers through Docker's Engine API. No Docker subprocess.
mod resources;
mod spec;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, bail, ensure};
use bollard::{
    Docker,
    container::StartContainerResult,
    models::{ContainerSummary, ContainerSummaryStateEnum as State},
    query_parameters::{
        CreateContainerOptions, ListContainersOptions, LogsOptions, RemoveContainerOptions,
    },
};
use futures_util::{StreamExt, TryStreamExt, stream};
use locker_core::Project;

const LIMIT: usize = 4;

pub struct Engine(Docker);

pub enum Event<'a> {
    Pulling(&'a str),
    Running(&'a str),
    Started(&'a str),
    Removed(&'a str),
    Rollback,
}

pub struct Status {
    pub service: String,
    pub image: String,
    pub state: String,
    id: String,
    fingerprint: String,
}

type Inventory = BTreeMap<String, Status>;

impl Engine {
    pub async fn connect() -> Result<Self> {
        let api = Docker::connect_with_defaults()
            .context("select a local Docker socket or named pipe")?
            .negotiate_version()
            .await
            .context("could not reach the local container engine")?;
        Ok(Self(api))
    }

    pub async fn ps(&self, p: &Project) -> Result<BTreeMap<String, Status>> {
        let options = ListContainersOptions {
            all: true,
            filters: Some(HashMap::from([(
                "label".into(),
                vec![format!("{}={}", spec::PROJECT, p.name())],
            )])),
            ..Default::default()
        };
        let mut inventory = Inventory::new();
        for container in self.0.list_containers(Some(options)).await? {
            let status = owned_container(p, container)?;
            ensure!(
                inventory.insert(status.service.clone(), status).is_none(),
                "duplicate service in engine"
            );
        }
        Ok(inventory)
    }

    pub async fn logs(
        &self,
        p: &Project,
        service: &str,
        tail: u32,
        mut write: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let inventory = self.ps(p).await?;
        let item = inventory
            .get(service)
            .with_context(|| format!("no container for [{service}] in {}", p.name()))?;
        let options = LogsOptions {
            stdout: true,
            stderr: true,
            tail: tail.to_string(),
            ..Default::default()
        };
        let mut lines = self.0.logs(&item.id, Some(options));
        while let Some(line) = lines.try_next().await? {
            write(line.as_ref())?;
        }
        Ok(())
    }

    pub async fn up(&self, p: &Project, report: impl Fn(Event<'_>)) -> Result<()> {
        let existing = self.ps(p).await?;
        preflight(p, &existing)?;
        let network = resources::network_id(&self.0, p).await?;
        let missing: BTreeSet<_> = p
            .services()
            .iter()
            .filter(|(name, _)| !existing.contains_key(*name))
            .map(|(_, svc)| svc.image.as_str())
            .collect();
        resources::ensure_images(&self.0, missing, &report).await?;
        resources::ensure_volumes(&self.0, p).await?;
        let new_network = if network.is_none() {
            Some(resources::create_network(&self.0, p).await?)
        } else {
            None
        };

        let mut changes = Vec::new();
        for batch in p.waves() {
            // Finish all in-flight requests even after one fails, so every created
            // container has a known ID for rollback.
            let mut results = stream::iter(batch)
                .map(|name| self.start(p, name, existing.get(name)))
                .buffered(LIMIT);
            let mut errors = Vec::new();
            while let Some((name, change, result)) = results.next().await {
                if let Some(change) = change {
                    changes.push(change);
                }
                match result {
                    Err(e) => errors.push(format!("[{name}] {e:#}")),
                    Ok(StartContainerResult::AlreadyStarted) => report(Event::Running(name)),
                    Ok(StartContainerResult::Started) => report(Event::Started(name)),
                }
            }
            if !errors.is_empty() {
                report(Event::Rollback);
                for change in changes.into_iter().rev() {
                    let result = match change {
                        Change::Created(id) => {
                            self.0
                                .remove_container(
                                    &id,
                                    Some(RemoveContainerOptions {
                                        force: true,
                                        ..Default::default()
                                    }),
                                )
                                .await
                        }
                        Change::Resumed(id) => self.0.stop_container(&id, None).await.map(|_| ()),
                    };
                    if let Err(e) = result {
                        errors.push(format!("rollback: {e}"));
                    }
                }
                if let Some(id) = new_network
                    && let Err(e) = self.0.remove_network(&id).await
                {
                    errors.push(format!("network rollback: {e}"));
                }
                bail!("{}", errors.join("\n"));
            }
        }
        Ok(())
    }

    async fn start<'a>(
        &self,
        p: &Project,
        name: &'a str,
        old: Option<&Status>,
    ) -> (&'a str, Option<Change>, Result<StartContainerResult>) {
        if let Some(item) = old {
            if item.state == "running" {
                return (name, None, Ok(StartContainerResult::AlreadyStarted));
            }
            let result = self.0.start_container(&item.id, None).await;
            let change = matches!(result, Ok(StartContainerResult::Started))
                .then(|| Change::Resumed(item.id.clone()));
            return (name, change, result.map_err(Into::into));
        }
        let options = CreateContainerOptions {
            name: Some(spec::scoped(p, name)),
            ..Default::default()
        };
        match self
            .0
            .create_container(Some(options), spec::body(p, name))
            .await
        {
            Err(e) => (name, None, Err(e.into())),
            Ok(created) => {
                let result = self.0.start_container(&created.id, None).await;
                (
                    name,
                    Some(Change::Created(created.id)),
                    result.map_err(Into::into),
                )
            }
        }
    }

    pub async fn down(&self, p: &Project, report: impl Fn(Event<'_>)) -> Result<()> {
        let mut existing = self.ps(p).await?;
        let network = resources::network_id(&self.0, p).await?;
        // Include services removed from the file, but only after verifying ownership.
        let mut order = Vec::new();
        for name in p.waves().iter().rev().flatten() {
            if let Some(status) = existing.remove(name) {
                order.push(status);
            }
        }
        order.extend(existing.into_values());
        for item in order {
            self.0
                .stop_container(&item.id, None)
                .await
                .with_context(|| format!("stopping [{}]", item.service))?;
            self.0
                .remove_container(&item.id, None)
                .await
                .with_context(|| format!("removing [{}]", item.service))?;
            report(Event::Removed(&item.service));
        }
        if let Some(id) = network {
            self.0.remove_network(&id).await?;
        }
        Ok(())
    }
}

enum Change {
    Created(String),
    Resumed(String),
}

fn owned_container(p: &Project, container: ContainerSummary) -> Result<Status> {
    let labels = container.labels.context("missing container labels")?;
    let service = labels
        .get(spec::SERVICE)
        .context("missing Locker service label")?;
    let expected = format!("/{}", spec::scoped(p, service));
    ensure!(
        labels.get(spec::PROJECT).map(String::as_str) == Some(p.name())
            && container
                .names
                .as_ref()
                .is_some_and(|names| names.contains(&expected)),
        "unexpected container in project {}, refusing to manage it",
        p.name()
    );
    Ok(Status {
        id: container.id.context("missing container ID")?,
        service: service.clone(),
        fingerprint: labels
            .get(spec::CONFIG)
            .context("missing Locker spec label")?
            .clone(),
        state: container.state.unwrap_or(State::EMPTY).to_string(),
        image: container.image.unwrap_or_default(),
    })
}

fn preflight(p: &Project, existing: &Inventory) -> Result<()> {
    for (name, item) in existing {
        ensure!(
            p.services()
                .get(name)
                .is_some_and(|svc| spec::fingerprint(svc) == item.fingerprint),
            "[{name}] changed or was removed. Review the project, then run down and up to recreate its containers"
        );
        ensure!(
            matches!(item.state.as_str(), "created" | "exited" | "running"),
            "[{name}] is {}, resolve its state before starting",
            item.state
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unrelated_names_projects_and_changed_specs() {
        let p = Project::parse("sample", "[db]\nimage='db:1'").unwrap();
        let mut c = ContainerSummary {
            id: Some("test-id".into()),
            labels: spec::body(&p, "db").labels,
            names: Some(vec!["/unrelated".into()]),
            state: Some(State::RUNNING),
            ..Default::default()
        };
        assert!(owned_container(&p, c.clone()).is_err());
        c.names = Some(vec!["/locker_sample_db".into()]);
        let existing = Inventory::from([("db".into(), owned_container(&p, c.clone()).unwrap())]);
        assert!(preflight(&p, &existing).is_ok());
        let changed = Project::parse("sample", "[db]\nimage='db:2'").unwrap();
        assert!(preflight(&changed, &existing).is_err());
        c.labels
            .as_mut()
            .unwrap()
            .insert(spec::PROJECT.into(), "unrelated".into());
        assert!(owned_container(&p, c).is_err());
    }
}
