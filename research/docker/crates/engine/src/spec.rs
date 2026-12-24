//! Translate one validated service into engine requests.
use std::collections::HashMap;

use bollard::models::{
    ContainerCreateBody, EndpointSettings, HostConfig, Mount, MountType, NetworkingConfig,
    PortBinding, PortMap,
};
use locker_core::{Project, Service};
use sha2::{Digest, Sha256};

pub const PROJECT: &str = "io.locker.project";
pub const SERVICE: &str = "io.locker.service";
pub const CONFIG: &str = "io.locker.spec.v1";

pub fn network(p: &Project) -> String {
    format!("locker_{}", p.name())
}
pub fn scoped(p: &Project, name: &str) -> String {
    format!("{}_{name}", network(p))
}
pub fn labels(p: &Project) -> HashMap<String, String> {
    HashMap::from([(PROJECT.to_owned(), p.name().to_owned())])
}

pub fn fingerprint(service: &Service) -> String {
    // All maps in Service are ordered. Keep the actual environment out of labels.
    let bytes = serde_json::to_vec(service).expect("Service contains only JSON-compatible fields");
    format!("{:x}", Sha256::digest(bytes))
}

pub fn body(p: &Project, name: &str) -> ContainerCreateBody {
    let service = &p.services()[name];
    let mut labels = labels(p);
    labels.insert(SERVICE.into(), name.into());
    labels.insert(CONFIG.into(), fingerprint(service));

    let mut ports = PortMap::new();
    for port in &service.ports {
        let bindings = ports.entry(format!("{}/tcp", port.container)).or_default();
        bindings.get_or_insert_with(Vec::new).push(PortBinding {
            host_ip: Some("127.0.0.1".to_owned()),
            host_port: Some(port.host.to_string()),
        });
    }
    let mounts = service
        .volumes
        .iter()
        .map(|v| Mount {
            typ: Some(MountType::VOLUME),
            source: Some(scoped(p, &v.name)),
            target: Some(v.target.clone()),
            read_only: Some(v.read_only),
            ..Default::default()
        })
        .collect();
    let endpoint = EndpointSettings {
        aliases: Some(vec![name.to_owned()]),
        ..Default::default()
    };
    ContainerCreateBody {
        image: Some(service.image.clone()),
        env: Some(
            service
                .env
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect(),
        ),
        cmd: (!service.command.is_empty()).then(|| service.command.clone()),
        labels: Some(labels),
        exposed_ports: Some(ports.keys().cloned().collect()),
        host_config: Some(HostConfig {
            port_bindings: Some(ports),
            network_mode: Some(network(p)),
            mounts: Some(mounts),
            ..Default::default()
        }),
        networking_config: Some(NetworkingConfig {
            endpoints_config: Some(HashMap::from([(network(p), endpoint)])),
        }),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_names_uses_dns_aliases_and_limits_published_ports() {
        let p = Project::parse(
            "demo",
            r#"
            [web]
            image = "test"
            ports = ["3333:80","4444:80"]
            volumes = ["data:/tmp/data:ro"]
            env = { TOKEN = "private" }
        "#,
        )
        .unwrap();
        let config = body(&p, "web");
        let labels = config.labels.unwrap();
        assert_eq!(labels[PROJECT], "demo");
        assert!(!labels.values().any(|v| v.contains("private")));
        let host = config.host_config.unwrap();
        let ports = host.port_bindings.unwrap();
        let bindings = ports["80/tcp"].as_ref().unwrap();
        assert_eq!(bindings.len(), 2);
        assert!(
            bindings
                .iter()
                .all(|b| b.host_ip.as_deref() == Some("127.0.0.1"))
        );
        let mounts = host.mounts.unwrap();
        assert_eq!(mounts[0].source.as_deref(), Some("locker_demo_data"));
        assert_eq!(mounts[0].read_only, Some(true));
        let nets = config.networking_config.unwrap().endpoints_config.unwrap();
        assert_eq!(nets["locker_demo"].aliases.as_ref().unwrap(), &["web"]);
    }
}
