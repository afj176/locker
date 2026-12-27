//! The way into a user namespace, with the remedy when AppArmor refuses it.
use anyhow::{Context, Result};
use std::{env, fmt, fs, io, path::PathBuf};

/// While this reads 1, AppArmor refuses user namespaces to programs without a
/// profile. That is the default on Ubuntu 24.04 and later.
const SWITCH: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";

/// The kernel refused, and AppArmor's restriction is on.
#[derive(Debug)]
struct Refused {
    cause: io::Error,
    /// The `locker` command beside this program.
    cli: PathBuf,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cli = self.cli.to_string_lossy();
        let cli = shlex::try_quote(&cli).unwrap_or(cli.as_ref().into());
        write!(
            f,
            "{}\n\n\
             AppArmor refuses user namespaces to programs without a profile on this machine,\n\
             the default on Ubuntu 24.04 and later. Locker needs them to run containers.\n\
             Allow the Locker programs in this account once:\n\n  \
             {cli} apparmor | sudo sh\n\n\
             Without `| sudo sh` the command only prints what would run.",
            self.cause
        )
    }
}

impl std::error::Error for Refused {}

/// `restricted` is whether [`SWITCH`] reads 1. `program` is this executable.
fn explain(cause: io::Error, restricted: bool, program: Option<PathBuf>) -> anyhow::Error {
    let denied = matches!(cause.raw_os_error(), Some(libc::EPERM | libc::EACCES));
    match program {
        Some(program) if denied && restricted => Refused {
            cause,
            cli: program.with_file_name("locker"),
        }
        .into(),
        _ => cause.into(),
    }
}

fn refused(cause: io::Error) -> anyhow::Error {
    let restricted = fs::read_to_string(SWITCH).is_ok_and(|value| value.trim() == "1");
    explain(cause, restricted, env::current_exe().ok())
}

/// Leave the host's user namespace as UID and GID 1000, mapped to the caller's
/// own. `more` joins further namespaces in the same call. The caller must be
/// single threaded and unprivileged.
pub fn enter(more: libc::c_int) -> Result<()> {
    // SAFETY: the ID queries take no pointers and unshare receives only flags.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    if unsafe { libc::unshare(libc::CLONE_NEWUSER | more) } != 0 {
        return Err(refused(io::Error::last_os_error())).context("creating a user namespace");
    }
    // Under Ubuntu's restriction the call above succeeds and these writes fail.
    let write = |file: &str, text: String| fs::write(file, text).map_err(refused);
    write("/proc/self/uid_map", format!("1000 {uid} 1\n")).context("mapping uid")?;
    write("/proc/self/setgroups", "deny\n".into()).context("disabling setgroups")?;
    write("/proc/self/gid_map", format!("1000 {gid} 1\n")).context("mapping gid")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(errno: i32, restricted: bool) -> String {
        let program = Some(PathBuf::from(
            "/home/pat/my locker/releases/abc/locker-runtime-v1",
        ));
        format!(
            "{:#}",
            explain(io::Error::from_raw_os_error(errno), restricted, program)
        )
    }

    #[test]
    fn names_the_fix_only_when_apparmor_is_the_reason() {
        let text = told(libc::EPERM, true);
        assert!(text.starts_with("Operation not permitted"), "{text}");
        // The command is the `locker` beside the program, quoted for a shell.
        assert!(
            text.contains("\n  '/home/pat/my locker/releases/abc/locker' apparmor | sudo sh\n"),
            "{text}"
        );
        assert!(!told(libc::EPERM, false).contains("apparmor"));
        assert!(!told(libc::ENOSPC, true).contains("apparmor"));
        let unknown = explain(io::Error::from_raw_os_error(libc::EPERM), true, None);
        assert!(!format!("{unknown:#}").contains("apparmor"));
    }
}
