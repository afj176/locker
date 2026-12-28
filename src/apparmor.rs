//! The AppArmor profile that lets an installed Locker make user namespaces.
//! Ubuntu 24.04 and later refuse them to programs without a profile, and
//! Locker runs its containers in them.
use anyhow::Result;

/// Every program of a release, as an AppArmor glob after `locker`. The builder
/// and supervisor in `locker-project` and the runtime make user namespaces.
/// Naming all four keeps the profile right if that work moves between them.
#[cfg(any(target_os = "linux", test))]
const PROGRAMS: &str = "{,-project,-images,-runtime-v1}";

/// The profile: `name` for the programs that match the glob `programs`.
#[cfg(any(target_os = "linux", test))]
fn profile(name: &str, programs: &str) -> String {
    format!("abi <abi/4.0>,\nprofile {name} \"{programs}\" flags=(unconfined) {{\n  userns,\n}}\n")
}

/// A script for root. With an `owner`, `folder` holds that account's releases
/// and the profile is the account's own. Without one, a system package put the
/// programs in `folder` for every account.
#[cfg(any(target_os = "linux", test))]
pub fn script(folder: &str, owner: Option<u32>) -> Result<String> {
    anyhow::ensure!(
        folder.starts_with('/')
            && folder
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._+@- ".contains(c)),
        "AppArmor cannot name {folder} as it is written. \
         Write the profile by hand: https://locker.wiki/docs/desktop/#apparmor"
    );
    let (name, programs, again) = match owner {
        Some(owner) => (
            format!("locker-{owner}"),
            format!("{folder}/*/locker{PROGRAMS}"),
            "Run the installer or your command again.",
        ),
        None => (
            "locker".to_owned(),
            format!("{folder}/locker{PROGRAMS}"),
            "Run your command again.",
        ),
    };
    let file = format!("/etc/apparmor.d/{name}");
    let profile = profile(&name, &programs);
    Ok(format!(
        r#"#!/bin/sh
# Lets the Locker programs under {folder}
# make user namespaces. AppArmor refuses them to programs without a profile,
# the default on Ubuntu 24.04 and later, and Locker runs containers in them.
# Undo: sudo apparmor_parser -R {file} && sudo rm {file}
set -eu
umask 022
cat > {file} <<'PROFILE'
{profile}PROFILE
apparmor_parser -r {file}
echo 'Locker may make user namespaces now. {again}'
"#
    ))
}

#[cfg(target_os = "linux")]
pub fn run() -> Result<u8> {
    use anyhow::Context;
    use std::{env, fs, os::unix::fs::MetadataExt, path::Path};
    let program = env::current_exe()?.canonicalize()?;
    // A system package keeps the programs in one folder for every account.
    if crate::release::packaged().is_some() {
        let folder = program
            .parent()
            .context("Run this from an installed Locker")?;
        let folder = folder.to_str().context("Locker's folder is not UTF-8")?;
        print!("{}", script(folder, None)?);
        return Ok(0);
    }
    // An installed command lives at .../locker/releases/RELEASE/locker.
    let releases = program
        .parent()
        .and_then(Path::parent)
        .filter(|dir| dir.file_name().is_some_and(|name| name == "releases"))
        .context("Run this from an installed Locker")?;
    let owner = fs::metadata(releases)?.uid();
    let releases = releases.to_str().context("Locker's folder is not UTF-8")?;
    print!("{}", script(releases, Some(owner))?);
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
        let text = script("/home/pat/.local/share/locker/releases", Some(1001)).unwrap();
        assert!(text.starts_with("#!/bin/sh\n"));
        assert!(text.contains("cat > /etc/apparmor.d/locker-1001 <<'PROFILE'\n"));
        assert!(text.contains(
            "profile locker-1001 \"/home/pat/.local/share/locker/releases/*/\
             locker{,-project,-images,-runtime-v1}\" flags=(unconfined) {\n  userns,\n}\nPROFILE\n"
        ));
        assert!(text.contains("\napparmor_parser -r /etc/apparmor.d/locker-1001\n"));
        assert!(text.ends_with("Run the installer or your command again.'\n"));
    }

    #[test]
    fn apparmor_script_for_a_system_package_matches_the_profile_the_package_ships() {
        // The Debian package installs this file itself. `locker apparmor` must
        // write the same profile for the other packages.
        let shipped = include_str!("../packaging/linux/apparmor.profile");
        let text = script("/usr/lib/locker", None).unwrap();
        assert!(text.contains(&format!(
            "cat > /etc/apparmor.d/locker <<'PROFILE'\n{shipped}PROFILE\n"
        )));
        assert!(shipped.contains(
            "profile locker \"/usr/lib/locker/locker{,-project,-images,-runtime-v1}\" flags=(unconfined) {\n"
        ));
        assert!(text.contains("\napparmor_parser -r /etc/apparmor.d/locker\n"));
        assert!(text.contains("# Undo: sudo apparmor_parser -R /etc/apparmor.d/locker && sudo rm /etc/apparmor.d/locker\n"));
        assert!(text.ends_with("Run your command again.'\n"));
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
            assert!(script(folder, Some(1000)).is_err(), "{folder}");
            assert!(script(folder, None).is_err(), "{folder}");
        }
        assert!(script("/srv/my locker/releases", Some(1000)).is_ok());
    }
}
