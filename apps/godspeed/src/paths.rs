//! Application storage paths. Provider credentials keep their own locations.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub fn data_dir() -> PathBuf {
    resolve_data_dir(|name| std::env::var_os(name))
}

fn resolve_data_dir(mut env: impl FnMut(&str) -> Option<OsString>) -> PathBuf {
    if let Some(dir) = env("GODSPEED_DATA_DIR") {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    {
        // Explorer does not set HOME. Do not let a shell-specific HOME select
        // a different workspace from a desktop launch, or migrate credentials
        // between Unix-style and native Windows directories implicitly.
        let local = env("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env("USERPROFILE")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join("AppData").join("Local"))
            })
            .expect("LOCALAPPDATA and USERPROFILE not set; set GODSPEED_DATA_DIR");
        local.join("Godspeed")
    }
    #[cfg(not(windows))]
    {
        let home = PathBuf::from(env("HOME").expect("HOME not set"));
        let dir = home.join(".godspeed");
        // One-shot 0.2.0 migration: adopt the pre-rename data dir.
        if !dir.exists() {
            let old = home.join(".comet-native");
            if old.exists() && std::fs::rename(&old, &dir).is_ok() {
                eprintln!("migrated data dir {} -> {}", old.display(), dir.display());
            }
        }
        dir
    }
}

/// Create the data dir (and any missing parents) private to this user:
/// 0700 on Unix. An existing dir is left as is; [`tighten_data_dir`] fixes
/// its mode at startup. Windows keeps the per-user ACL of `%LOCALAPPDATA%`.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// What [`tighten_data_dir`] did.
#[derive(Debug, Default)]
pub struct Tightened {
    /// Paths whose mode was narrowed.
    pub changed: Vec<PathBuf>,
    /// Paths that could not be narrowed, with why.
    pub failed: Vec<(PathBuf, std::io::Error)>,
}

/// Best-effort startup pass over an existing data dir: the dir itself and
/// the directories that hold databases, transcripts, uploads and logs
/// become 0700, and the files in them (databases with their WAL/SHM,
/// settings, the message index, logs) 0600. Agent work trees (`scratch/`,
/// each agent's `work/`) are the user's code and keep their modes; the
/// private parent already closes them to other users. Symlinks are never
/// followed. Unix only; a no-op elsewhere.
pub fn tighten_data_dir(dir: &Path) -> Tightened {
    let mut out = Tightened::default();
    #[cfg(unix)]
    {
        if !dir.is_dir() {
            return out;
        }
        narrow(dir, 0o700, &mut out);
        files_in(dir, &mut out);
        let logs = dir.join("logs");
        narrow(&logs, 0o700, &mut out);
        files_in(&logs, &mut out);
        for name in ["agents", "agent-accounts", "turn-snapshots", "updates"] {
            narrow(&dir.join(name), 0o700, &mut out);
        }
        // Workspace scopes: `profiles/<profile>` and `orgs/<org>/<user>`.
        let mut scopes = Vec::new();
        for parent in ["profiles", "orgs"] {
            let parent = dir.join(parent);
            narrow(&parent, 0o700, &mut out);
            for child in subdirs(&parent) {
                narrow(&child, 0o700, &mut out);
                if parent.ends_with("orgs") {
                    scopes.extend(subdirs(&child));
                } else {
                    scopes.push(child);
                }
            }
        }
        for scope in scopes {
            narrow(&scope, 0o700, &mut out);
            files_in(&scope, &mut out);
            for name in ["journals", "uploads"] {
                narrow(&scope.join(name), 0o700, &mut out);
            }
        }
    }
    let _ = dir;
    out
}

/// Clear the group/other bits of `path` down to `mode` when any are set.
/// Missing paths and symlinks are skipped.
#[cfg(unix)]
fn narrow(path: &Path, mode: u32, out: &mut Tightened) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    let current = meta.permissions().mode() & 0o7777;
    if current & 0o077 == 0 {
        return;
    }
    match std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)) {
        Ok(()) => out.changed.push(path.to_path_buf()),
        Err(error) => out.failed.push((path.to_path_buf(), error)),
    }
}

/// Narrow every regular file directly in `dir` to 0600.
#[cfg(unix)]
fn files_in(dir: &Path, out: &mut Tightened) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_file()) {
            narrow(&entry.path(), 0o600, out);
        }
    }
}

#[cfg(unix)]
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(vars: &[(&str, &str)]) -> PathBuf {
        resolve_data_dir(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.into())
        })
    }

    #[test]
    fn explicit_data_dir_needs_no_home() {
        assert_eq!(
            resolve(&[("GODSPEED_DATA_DIR", "custom data")]),
            PathBuf::from("custom data")
        );
    }

    #[cfg(windows)]
    #[test]
    fn explorer_launch_without_home_uses_local_app_data() {
        assert_eq!(
            resolve(&[("LOCALAPPDATA", r"C:\Users\Test User\AppData\Local")]),
            PathBuf::from(r"C:\Users\Test User\AppData\Local\Godspeed"),
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_profile_fallback_handles_unicode_and_apostrophes() {
        assert_eq!(
            resolve(&[("USERPROFILE", r"C:\Users\O'Brien 日本語")]),
            PathBuf::from(r"C:\Users\O'Brien 日本語\AppData\Local\Godspeed"),
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_default_does_not_depend_on_shell_home() {
        assert_eq!(
            resolve(&[("HOME", r"D:\msys-home"), ("LOCALAPPDATA", r"C:\Local")]),
            PathBuf::from(r"C:\Local\Godspeed"),
        );
    }
}

#[cfg(all(test, unix))]
mod permission_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    fn set(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_new_data_dir_is_private() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("nested").join(".godspeed");
        create_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // Existing dirs are left to the startup pass.
        set(&dir, 0o755);
        create_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o755);
    }

    #[test]
    fn startup_tightens_an_existing_data_dir() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(".godspeed");
        let scope = dir.join("orgs").join("org_1").join("user_1");
        let profile = dir.join("profiles").join("local");
        let logs = dir.join("logs");
        let work = dir.join("agents").join("a1").join("work");
        let scratch = dir.join("scratch").join("chat-1");
        for d in [
            &scope.join("journals"),
            &profile.join("uploads"),
            &logs,
            &work,
            &scratch,
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        let files = [
            dir.join("agents.sqlite3"),
            dir.join("agents.sqlite3-wal"),
            dir.join("telegram.sqlite3"),
            dir.join("ui-settings.json"),
            logs.join("godspeed-headless.log"),
            scope.join("docs.sqlite3"),
            scope.join("docs.sqlite3-shm"),
            scope.join("message-index.sqlite"),
            profile.join("message-index.bin"),
        ];
        for f in &files {
            std::fs::write(f, b"x").unwrap();
            set(f, 0o644);
        }
        let user_code = scratch.join("build.sh");
        std::fs::write(&user_code, b"#!/bin/sh").unwrap();
        set(&user_code, 0o755);
        let outside = root.path().join("outside.txt");
        std::fs::write(&outside, b"x").unwrap();
        set(&outside, 0o644);
        std::os::unix::fs::symlink(&outside, dir.join("link.json")).unwrap();
        for d in [
            &dir,
            &logs,
            &scope,
            &profile,
            &dir.join("orgs"),
            &dir.join("agents"),
        ] {
            set(d, 0o755);
        }

        let report = tighten_data_dir(&dir);
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        for d in [
            &dir,
            &logs,
            &scope,
            &profile,
            &scope.join("journals"),
            &profile.join("uploads"),
            &dir.join("agents"),
        ] {
            assert_eq!(mode(d), 0o700, "{}", d.display());
        }
        for f in &files {
            assert_eq!(mode(f), 0o600, "{}", f.display());
        }
        // User code in work trees keeps its mode; symlink targets are untouched.
        assert_eq!(mode(&user_code), 0o755);
        assert_eq!(mode(&outside), 0o644);
        // A second pass has nothing left to do.
        assert!(tighten_data_dir(&dir).changed.is_empty());
    }
}
