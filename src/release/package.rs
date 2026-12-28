//! A system package owns this copy of Locker. Its package manager installs,
//! updates and removes the program files, so Locker's own updater stays out.
use anyhow::{Result, anyhow};
use std::{env, fs, io::Read, path::Path};

/// The file a system package leaves beside the programs. It holds one word
/// for the kind of package: `deb`, `rpm` or `pacman`.
const MARKER: &str = "packaged";

/// What the user asked this copy of Locker to do to itself.
#[derive(Clone, Copy)]
pub(super) enum Asked {
    Install,
    Update,
    Uninstall,
}

/// The kind of system package this program belongs to, if any.
pub fn kind() -> Option<String> {
    read(&env::current_exe().ok()?.canonicalize().ok()?)
}

fn read(program: &Path) -> Option<String> {
    let marker = program.with_file_name(MARKER);
    if !marker.is_file() {
        return None;
    }
    // A marker that cannot be read still says a package owns these files.
    let mut text = String::new();
    let _ = fs::File::open(marker).map(|file| file.take(64).read_to_string(&mut text));
    let word = text.trim();
    let plain = (1..=16).contains(&word.len())
        && word
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    Some(if plain { word } else { "system" }.into())
}

/// The command that removes Locker's own packages. Other packagers have theirs.
fn removal(kind: &str) -> &'static str {
    match kind {
        "deb" => ", for example: sudo apt remove locker-desktop",
        "rpm" => ", for example: sudo dnf remove locker-desktop",
        "pacman" => ", for example: sudo pacman -R locker-desktop-bin",
        _ => "",
    }
}

/// Why this copy leaves the request to the package manager. Nothing was done.
pub(super) fn refusal(kind: &str, asked: Asked) -> anyhow::Error {
    let owner = format!("Locker is installed here as a system package ({kind}).");
    match asked {
        Asked::Install | Asked::Update => anyhow!(
            "{owner} The package manager installs and updates it. \
             Nothing was downloaded or changed."
        ),
        Asked::Uninstall => anyhow!(
            "{owner} Remove it with the package manager{}. \
             Nothing was removed. Projects, images and volumes stay in your account.",
            removal(kind)
        ),
    }
}

/// `locker update --status` for a copy that a package manager updates.
pub(super) fn status(kind: &str, version: &str, json: bool) -> Result<u8> {
    let result = "the package manager updates Locker";
    if json {
        println!(
            "{}",
            serde_json::json!({"package":kind, "version":version, "automatic":false, "result":result})
        );
    } else {
        println!(
            "Locker {version}\n  source    system package ({kind})\n  automatic off\n  last      {result}"
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_marker_beside_the_program_makes_a_package() {
        let tmp = tempfile::tempdir().unwrap();
        let program = tmp.path().join("locker");
        assert_eq!(read(&program), None);
        // A folder of that name is not the marker a package leaves.
        fs::create_dir(tmp.path().join(MARKER)).unwrap();
        assert_eq!(read(&program), None);
        fs::remove_dir(tmp.path().join(MARKER)).unwrap();
        for (text, kind) in [
            ("deb\n", "deb"),
            ("rpm", "rpm"),
            ("pacman\n", "pacman"),
            // Still a package, whatever the file says. The text stays out of messages.
            ("", "system"),
            ("two words\n", "system"),
            ("\u{1b}[31mdeb", "system"),
            ("averyveryverylongword", "system"),
        ] {
            fs::write(tmp.path().join(MARKER), text).unwrap();
            assert_eq!(read(&program).as_deref(), Some(kind), "{text:?}");
        }
    }

    #[test]
    fn every_refusal_names_the_package_manager_and_says_nothing_changed() {
        for asked in [Asked::Install, Asked::Update] {
            let text = refusal("rpm", asked).to_string();
            assert!(text.contains("system package (rpm)"), "{text}");
            assert!(text.contains("The package manager installs and updates it"));
            assert!(text.ends_with("Nothing was downloaded or changed."));
        }
        for (kind, command) in [
            ("deb", "sudo apt remove locker-desktop."),
            ("rpm", "sudo dnf remove locker-desktop."),
            ("pacman", "sudo pacman -R locker-desktop-bin."),
            ("system", "Remove it with the package manager."),
        ] {
            let text = refusal(kind, Asked::Uninstall).to_string();
            assert!(text.contains(command), "{text}");
            assert!(text.contains("Nothing was removed."), "{text}");
        }
    }
}
