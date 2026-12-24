//! Prove that an exact repeat still needs no work. This path cannot pull,
//! run steps, publish a tag, or control a service. Any miss falls back to up.
use super::{Desired, builder, services::Slot};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use locker_core::{LIVE_CHECK_LIMIT, changes::Resolution};
use locker_images::{cache_root, reference::Reference, store::Store};
use ring::hmac;
use std::{collections::BTreeMap, fmt::Write, fs, io::Read, path::Path, time::Duration};

pub(super) fn recent(stamp: &Path, budget: u32) -> bool {
    budget > 0
        && fs::read_to_string(stamp).is_ok_and(|s| s == budget.to_string())
        && stamp
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|d| d < Duration::from_secs(60)))
}

fn number(bytes: &mut &[u8]) -> Result<usize> {
    let mut n = [0; 4];
    bytes.read_exact(&mut n)?;
    Ok(u32::from_le_bytes(n) as usize)
}
fn frame<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8]> {
    let n = number(bytes)?;
    let (front, rest) = bytes.split_at_checked(n).context("truncated input")?;
    *bytes = rest;
    Ok(front)
}

pub(super) struct Check {
    key: [u8; 32],
    saved: Vec<u8>,
}
impl Check {
    pub fn new() -> Result<Self> {
        let mut key = [0; 32];
        fs::File::open("/dev/urandom")?.read_exact(&mut key)?;
        Ok(Self { key, saved: vec![] })
    }
    pub fn remember(&mut self, saved: &[u8]) {
        self.saved = if saved.len() <= LIVE_CHECK_LIMIT {
            saved.to_vec()
        } else {
            vec![]
        };
    }
    pub fn attach(&self, address: &str) -> String {
        format!("{} {}\n", address.trim(), STANDARD.encode(self.key))
    }
    pub fn answer(
        &self,
        query: &[u8],
        d: &Desired,
        slots: &mut BTreeMap<String, Slot>,
    ) -> Result<String> {
        ensure!(query.len() == 48 && !self.saved.is_empty(), "unavailable");
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.key);
        let (nonce, tag) = query.split_at(16);
        hmac::verify(&key, &[nonce, &self.saved].concat(), tag)
            .map_err(|_| anyhow::anyhow!("miss"))?;
        let transaction = fs::File::open("apply.lock")?;
        transaction.try_lock()?;
        let mut bytes = self.saved.as_slice();
        let budget = number(&mut bytes)? as u32;
        ensure!(
            frame(&mut bytes)? == d.wire && !d.project.has_binds(),
            "project changed"
        );
        let cache = cache_root()?;
        let store = Store::inspect(cache.clone());
        let mut log = String::new();
        for name in d.project.services().keys() {
            ensure!(
                slots.get_mut(name).is_some_and(Slot::ready),
                "service changed"
            );
        }
        for (name, spec) in &d.project.workload().services {
            let image = &d.images[name];
            if spec.build.is_some() {
                ensure!(recent(&cache.join("last-sweep"), budget), "sweep needed");
                let hit = builder::check_hit(frame(&mut bytes)?, &mut log)?;
                ensure!(
                    matches!(hit,Resolution::Known(id) if id==image.to_string()),
                    "build changed"
                );
            }
            let row = store
                .peek_image(&Reference::parse(&spec.image)?)?
                .context("tag removed")?;
            ensure!(row.manifest == *image, "tag moved");
        }
        ensure!(bytes.is_empty(), "trailing contexts");
        writeln!(log, "{}", d.project.name())?;
        for name in d.project.workload().services.keys() {
            writeln!(log, "  unchanged {name}")?;
        }
        let sig = hmac::sign(
            &key,
            &[b"answer".as_slice(), query, log.as_bytes()].concat(),
        );
        Ok(format!("{} {log}", STANDARD.encode(sig)))
    }
}
