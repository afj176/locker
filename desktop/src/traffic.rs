//! Selected policy only. The operator file and gateway fingerprint never
//! cross the webview boundary. Each connection can own one local listener.
use super::*;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Stdio},
    sync::Arc,
    thread,
};

pub(super) fn change(view: &Value, req: &Request) -> Result<OsString> {
    let report = &view["traffic"];
    ensure!(
        report["controls"] == 1
            && report["pending"] == false
            && view["pending"] == false
            && report["balance"].is_string(),
        "Refresh Traffic after deployment"
    );
    let edit = req.change.as_ref().context("Review a traffic change")?;
    let doc = json!({"revision":view["revision"],"deployment":view["deployment"],"change":edit});
    let text = serde_json::to_string(&doc)?;
    ensure!(text.len() <= 4096, "Traffic edit too large");
    Ok(text.into())
}

pub(super) struct Listener {
    child: Child,
    member: Option<String>,
    ready: Arc<std::sync::atomic::AtomicBool>,
    errors: Option<thread::JoinHandle<String>>,
    message: String,
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.child.stdin.take();
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}
impl Listener {
    pub(super) fn start(mut cli: Command, view: &Value, req: &Request) -> Result<Self> {
        let report = &view["traffic"];
        let config = &report["ingress"];
        ensure!(
            report["controls"] == 1
                && report["pending"] == false
                && config.is_object()
                && req.confirm.as_deref().is_some_and(|p| view["project"] == p),
            "Confirm the active project's name"
        );
        let fingerprint = report["fingerprint"]
            .as_str()
            .context("Missing policy review")?;
        cli.arg(format!("--listen={fingerprint}"));
        let members = config["gateways"].as_object();
        if let Some(name) = req.instance.as_deref() {
            ensure!(
                members.is_some_and(|m| m.contains_key(name)) && !name.starts_with('-'),
                "Choose an enrolled gateway"
            );
            cli.args(["--gateway", name]);
        } else {
            ensure!(members.is_none_or(|m| m.is_empty()), "Choose a gateway");
        }
        let mut child = cli
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let output = child.stdout.take().unwrap();
        let errors = child.stderr.take().unwrap();
        let flag = ready.clone();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if line == "READY" {
                    flag.store(true, std::sync::atomic::Ordering::Release);
                }
            }
        });
        let errors = thread::spawn(move || {
            let mut last = String::new();
            for line in BufReader::new(errors).lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    last = line.chars().take(420).collect();
                }
            }
            last
        });
        Ok(Self {
            child,
            member: req.instance.clone(),
            ready,
            errors: Some(errors),
            message: String::new(),
        })
    }
    pub(super) fn status(&mut self) -> Result<Value> {
        let live = self.child.try_wait()?.is_none();
        // A fast bind failure can exit before the reader sees the last line.
        if !live && let Some(errors) = self.errors.take() {
            self.message = errors.join().unwrap_or_default();
        }
        let ready = self.ready.load(std::sync::atomic::Ordering::Acquire);
        Ok(json!({"live":live,"ready":live&&ready,"member":self.member,
            "error":(!live).then_some(&self.message)}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_are_bound_to_the_current_deployment() -> Result<()> {
        let req: Request = serde_json::from_value(
            json!({"id":3,"op":"reviewtraffic","revision":2,"index":0,"change":{"kind":"balance","mode":"adaptive"},"value":"--expect=other"}),
        )?;
        let mut view = json!({"traffic":{"controls":1,"pending":false,"balance":"round_robin"},"pending":false,"revision":45,"deployment":"live"});
        let doc: Value = serde_json::from_str(change(&view, &req)?.to_str().unwrap())?;
        assert_eq!(
            doc,
            json!({"revision":45,"deployment":"live","change":{"kind":"balance","mode":"adaptive"}})
        );
        view["pending"] = true.into();
        assert!(change(&view, &req).is_err());
        view["pending"] = false.into();
        view["traffic"]["controls"] = Value::Null;
        assert!(change(&view, &req).is_err());
        Ok(())
    }
    #[test]
    fn reject_gateway_start_before_spawning() -> Result<()> {
        let view = json!({"project":"test","traffic":{"fingerprint":"test","controls":1,"pending":false,"ingress":{"gateways":{"north":"127.0.0.1:8443"}}}});
        let mut req: Request = serde_json::from_value(
            json!({"op":"startgateway","id":4,"confirm":"test","instance":"outside"}),
        )?;
        let reject = |r: &Request| {
            Listener::start(Command::new("unused"), &view, r)
                .err()
                .unwrap()
                .to_string()
        };
        assert!(reject(&req).contains("enrolled gateway"));
        req.confirm = Some("elsewhere".into());
        assert!(reject(&req).contains("Confirm"));
        req.confirm = Some("test".into());
        req.instance = None;
        assert!(reject(&req).contains("Choose a gateway"));
        Ok(())
    }
}
