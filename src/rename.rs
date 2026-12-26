//! Sashlight was called Casement up to version 0.2. This brings along what that left behind.

use crate::settings;
use std::io::Result;
use std::path::Path;

const OLD: &str = "casement";

/// Take over Casement's settings and saved windows, unless there are newer ones.
pub fn bring_over() {
    if std::env::var_os("SASHLIGHT_CONFIG_DIR").is_some() {
        return;
    }
    let (config, state) = (settings::config_dir(), settings::state_dir());
    if let Err(e) = copy_settings(&config.with_file_name(OLD), &config) {
        eprintln!("sashlight: could not copy the settings of Casement: {e}");
    }
    if let Err(e) = move_state(&state.with_file_name(OLD), &state) {
        eprintln!("sashlight: could not take over the saved windows of Casement: {e}");
    }
}

/// The old settings stay where they are, as a backup.
fn copy_settings(old: &Path, new: &Path) -> Result<()> {
    let (from, to) = (old.join("settings.json"), new.join("settings.json"));
    if to.symlink_metadata().is_ok() || !from.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(new)?;
    if from.is_symlink() {
        // Kept elsewhere, as with dotfiles: go on using that file
        return std::os::unix::fs::symlink(from.canonicalize()?, to);
    }
    let text = std::fs::read_to_string(&from)?.replace("\"Casement.Shells\"", "\"Sashlight.Shells\"").replacen(
        "// Casement settings.",
        "// Sashlight settings.",
        1,
    );
    settings::write_atomic(&to, &text)
}

/// Moved, not copied: the text of old windows may hold secrets, and nothing would ever delete it there.
fn move_state(old: &Path, new: &Path) -> Result<()> {
    if new.exists() || !old.exists() {
        return Ok(());
    }
    std::fs::rename(old, new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casement_is_taken_over_once() {
        let tmp = tempfile::tempdir().unwrap();
        let (old, new) = (tmp.path().join("casement"), tmp.path().join("deep/sashlight"));
        copy_settings(&old, &new).unwrap();
        move_state(&old, &new).unwrap();
        assert!(!new.exists());

        std::fs::create_dir(&old).unwrap();
        let text = "// Casement settings. Hi\n{ \"source\": \"Casement.Shells\", \"name\": \"Casement\" } // mine";
        std::fs::write(old.join("settings.json"), text).unwrap();
        copy_settings(&old, &new).unwrap();
        let copy = || std::fs::read_to_string(new.join("settings.json")).unwrap();
        assert_eq!(copy(), "// Sashlight settings. Hi\n{ \"source\": \"Sashlight.Shells\", \"name\": \"Casement\" } // mine");
        assert_eq!(std::fs::read_to_string(old.join("settings.json")).unwrap(), text);

        // What is there already wins
        std::fs::write(new.join("settings.json"), "{}").unwrap();
        copy_settings(&old, &new).unwrap();
        move_state(&old, &new).unwrap();
        assert_eq!(copy(), "{}");
        assert!(old.exists());

        let state = tmp.path().join("state");
        move_state(&old, &state).unwrap();
        assert!(state.join("settings.json").exists() && !old.exists());
    }

    #[test]
    fn linked_settings_stay_linked() {
        let tmp = tempfile::tempdir().unwrap();
        let (old, new) = (tmp.path().join("casement"), tmp.path().join("sashlight"));
        std::fs::create_dir(&old).unwrap();
        std::fs::write(tmp.path().join("dotfile.json"), "{}").unwrap();
        std::os::unix::fs::symlink("../dotfile.json", old.join("settings.json")).unwrap();
        copy_settings(&old, &new).unwrap();
        assert!(new.join("settings.json").is_symlink());
        assert_eq!(std::fs::read_to_string(new.join("settings.json")).unwrap(), "{}");
    }
}
