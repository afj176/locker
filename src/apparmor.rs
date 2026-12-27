//! The AppArmor profile that lets an installed Locker make user namespaces.
//! Ubuntu 24.04 and later refuse them to programs without a profile, and
//! Locker runs its containers in them.
use anyhow::Result;

/// Every program of a release, as an AppArmor glob after `locker`. The builder
/// and supervisor in `locker-project` and the runtime make user namespaces.
/// Naming all four keeps the profile right if that work moves between them.
#[cfg(any(target_os = "linux", test))]
const PROGRAMS: &str = "{,-project,-images,-runtime-v1}";

/// A script for root. `releases` is the folder that holds this account's
/// releases and `owner` is the account's user ID.
#[cfg(any(target_os = "linux", test))]
pub fn script(releases: &str, owner: u32) -> Result<String> {
    anyhow::ensure!(
        releases.starts_with('/')
            && releases
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._+@- ".contains(c)),
        "AppArmor cannot name {releases} as it is written. \
         Write the profile by hand: https://locker.wiki/docs/desktop/#apparmor"
    );
    let file = format!("/etc/apparmor.d/locker-{owner}");
    Ok(format!(
        r#"#!/bin/sh
# Lets the Locker programs under {releases}
# make user namespaces. AppArmor refuses them to programs without a profile,
# the default on Ubuntu 24.04 and later, and Locker runs containers in them.
# Undo: sudo apparmor_parser -R {file} && sudo rm {file}
set -eu
umask 022
cat > {file} <<'PROFILE'
abi <abi/4.0>,
profile locker-{owner} "{releases}/*/locker{PROGRAMS}" flags=(unconfined) {{
  userns,
}}
PROFILE
apparmor_parser -r {file}
echo 'Locker may make user namespaces now. Run the installer or your command again.'
"#
    ))
}

#[cfg(target_os = "linux")]
pub fn run() -> Result<u8> {
    use anyhow::Context;
    use std::{env, fs, os::unix::fs::MetadataExt, path::Path};
    // An installed command lives at .../locker/releases/RELEASE/locker.
    let program = env::current_exe()?.canonicalize()?;
    let releases = program
        .parent()
        .and_then(Path::parent)
        .filter(|dir| dir.file_name().is_some_and(|name| name == "releases"))
        .context("Run this from an installed Locker")?;
    let owner = fs::metadata(releases)?.uid();
    let releases = releases.to_str().context("Locker's folder is not UTF-8")?;
    print!("{}", script(releases, owner)?);
    Ok(0)
}

#[cfg(not(target_os = "linux"))]
pub fn run() -> Result<u8> {
    anyhow::bail!(
        "Only a Linux computer needs this. Here Locker runs containers in its own Linux guest."
    )
}

#[cfg(test)]
mod tests {
    use super::script;

    #[test]
    fn apparmor_script_names_one_account_and_its_programs() {
        let text = script("/home/pat/.local/share/locker/releases", 1001).unwrap();
        assert!(text.starts_with("#!/bin/sh\n"));
        assert!(text.contains("cat > /etc/apparmor.d/locker-1001 <<'PROFILE'\n"));
        assert!(text.contains(
            "profile locker-1001 \"/home/pat/.local/share/locker/releases/*/\
             locker{,-project,-images,-runtime-v1}\" flags=(unconfined) {\n  userns,\n}\nPROFILE\n"
        ));
        assert!(text.contains("\napparmor_parser -r /etc/apparmor.d/locker-1001\n"));
    }

    #[test]
    fn apparmor_script_refuses_a_folder_it_cannot_quote() {
        for folder in [
            "home/pat/releases",
            "/home/p\"at/releases",
            "/home/*/releases",
            "/home/pat\nPROFILE\nrm -rf /\n/releases",
            "/home/{a,b}/releases",
            "/home/$HOME/releases",
        ] {
            assert!(script(folder, 1000).is_err(), "{folder}");
        }
        assert!(script("/srv/my locker/releases", 1000).is_ok());
    }
}
