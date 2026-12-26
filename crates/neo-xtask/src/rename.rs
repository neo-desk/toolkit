//! When an app's shown name changes, a copy installed under the old name
//! takes the new one the first time the new program runs. An update only
//! replaces the program, so the bundle, the menu entry or the Start menu
//! shortcut around it keep the old name until then. The program, its app ID
//! and its settings stay as they were.

use std::path::{Path, PathBuf};

use crate::AppInfo;

/// The bundle a program runs from, and the bundle beside it under `name`,
/// when the two differ: `/Applications/Installer.app` and
/// `/Applications/NeoToolbox.app` for
/// `/Applications/Installer.app/Contents/MacOS/neo-installer`.
pub fn renamed_bundle(exe: &Path, name: &str) -> Option<(PathBuf, PathBuf)> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    if macos.file_name()? != "MacOS" || contents.file_name()? != "Contents" || bundle.extension()? != "app" {
        return None;
    }
    let to = bundle.with_file_name(format!("{name}.app"));
    (to != bundle).then(|| (bundle.to_path_buf(), to))
}

/// The Info.plist with the app's shown name changed to `name`, when it is
/// this app's (it names `id`) and is not called that already.
pub fn plist_named(plist: &str, id: &str, name: &str) -> Option<String> {
    if !plist.contains(&format!("<string>{id}</string>")) {
        return None;
    }
    let mut out = plist.to_owned();
    for key in ["CFBundleName", "CFBundleDisplayName"] {
        let open = format!("<key>{key}</key><string>");
        let Some(start) = out.find(&open).map(|i| i + open.len()) else { continue };
        let Some(len) = out[start..].find("</string>") else { continue };
        out.replace_range(start..start + len, name);
    }
    (out != plist).then_some(out)
}

/// Gives the copy of `app` that runs from `exe` its current name, if it was
/// installed under another: on macOS its bundle and Info.plist, on Linux
/// its menu entry (written as `entry`), on Windows its Start menu shortcut.
/// Says what it changed, or nothing when nothing needed it.
pub fn adopt_name(app: &AppInfo, exe: &Path, entry: &str) -> Result<Option<String>, String> {
    imp::adopt(app, exe, entry)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::process::Command;

    pub fn adopt(app: &AppInfo, exe: &Path, _entry: &str) -> Result<Option<String>, String> {
        let Some((bundle, to)) = renamed_bundle(exe, app.name) else { return Ok(None) };
        let plist_path = bundle.join("Contents/Info.plist");
        let plist = std::fs::read_to_string(&plist_path).map_err(|e| format!("{}: {e}", plist_path.display()))?;
        let Some(named) = plist_named(&plist, app.id, app.name) else { return Ok(None) };
        std::fs::write(&plist_path, named).map_err(|e| format!("{}: {e}", plist_path.display()))?;
        // Another copy already under the new name is left as it is; this one
        // keeps its folder's name, with the new name shown.
        let at = if to.exists() {
            bundle.clone()
        } else {
            std::fs::rename(&bundle, &to).map_err(|e| format!("rename {} to {}: {e}", bundle.display(), to.display()))?;
            to.clone()
        };
        let requirement = format!("=designated => identifier \"{}\"", app.id);
        let _ = Command::new("codesign").args(["--force", "--deep", "--sign", "-", "--identifier", app.id, "-r", &requirement]).arg(&at).output();
        let lsregister = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
        if at != bundle {
            let _ = Command::new(lsregister).arg("-u").arg(&bundle).output();
        }
        let _ = Command::new(lsregister).arg("-f").arg(&at).output();
        Ok(Some(format!("{} is now {}", bundle.display(), at.display())))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::*;

    /// A menu entry's shown name: its `Name=` line.
    fn entry_name(entry: &str) -> Option<&str> {
        entry.lines().find_map(|l| l.strip_prefix("Name=")).map(str::trim)
    }

    pub fn adopt(app: &AppInfo, _exe: &Path, entry: &str) -> Result<Option<String>, String> {
        adopt_in(&crate::platform::prefix(), app, entry)
    }

    /// The same, for the menu entries under `prefix`/share/applications.
    pub fn adopt_in(prefix: &Path, app: &AppInfo, entry: &str) -> Result<Option<String>, String> {
        let path = prefix.join("share/applications").join(format!("{}.desktop", app.id));
        let Ok(now) = std::fs::read_to_string(&path) else { return Ok(None) };
        if entry_name(&now) == Some(app.name) || entry_name(entry) != Some(app.name) {
            return Ok(None);
        }
        std::fs::write(&path, entry).map_err(|e| format!("{}: {e}", path.display()))?;
        let _ = std::process::Command::new("update-desktop-database").arg(prefix.join("share/applications")).output();
        Ok(Some(format!("{} now shows {}", path.display(), app.name)))
    }
}

#[cfg(windows)]
mod imp {
    use super::*;

    pub fn adopt(app: &AppInfo, _exe: &Path, _entry: &str) -> Result<Option<String>, String> {
        let menu = crate::platform::start_menu();
        let old = menu.join(format!("{}.lnk", app.former));
        let new = menu.join(format!("{}.lnk", app.name));
        if app.former == app.name || !old.exists() || new.exists() {
            return Ok(None);
        }
        std::fs::rename(&old, &new).map_err(|e| format!("rename {} to {}: {e}", old.display(), new.display()))?;
        Ok(Some(format!("{} is now {}", old.display(), new.display())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_under_the_old_name_is_found_from_its_program() {
        let exe = Path::new("/Applications/Installer.app/Contents/MacOS/neo-installer");
        assert_eq!(renamed_bundle(exe, "NeoToolbox"), Some((PathBuf::from("/Applications/Installer.app"), PathBuf::from("/Applications/NeoToolbox.app"))));
        assert_eq!(renamed_bundle(Path::new("/Applications/NeoToolbox.app/Contents/MacOS/neo-installer"), "NeoToolbox"), None, "already called that");
        assert_eq!(renamed_bundle(Path::new("/home/a/.local/bin/neo-installer"), "NeoToolbox"), None, "a plain program");
    }

    const PLIST: &str = "<dict>\n    <key>CFBundleDisplayName</key><string>Installer</string>\n    <key>CFBundleIdentifier</key><string>org.neo.Installer</string>\n    <key>CFBundleName</key><string>Installer</string>\n    <key>CFBundleShortVersionString</key><string>0.1.6</string>\n</dict>";

    #[test]
    fn the_plist_takes_the_new_name_and_keeps_the_rest() {
        let named = plist_named(PLIST, "org.neo.Installer", "NeoToolbox").expect("renamed");
        assert!(named.contains("<key>CFBundleName</key><string>NeoToolbox</string>") && named.contains("<key>CFBundleDisplayName</key><string>NeoToolbox</string>"));
        assert!(named.contains("<string>0.1.6</string>") && named.contains("<string>org.neo.Installer</string>"));
        assert_eq!(plist_named(&named, "org.neo.Installer", "NeoToolbox"), None, "nothing left to change");
        assert_eq!(plist_named(PLIST, "org.neo.Files", "NeoToolbox"), None, "another app's");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_menu_entry_under_the_old_name_is_written_again() {
        let dir = std::env::temp_dir().join(format!("neo-rename-{}", std::process::id()));
        let apps = dir.join("share/applications");
        std::fs::create_dir_all(&apps).unwrap();
        let app = crate::catalog::find("neo-installer").unwrap().app;
        let entry = crate::catalog::find("neo-installer").unwrap().entry;
        let path = apps.join("org.neo.Installer.desktop");
        std::fs::write(&path, entry.replace("Name=NeoToolbox", "Name=Installer")).unwrap();
        assert!(imp::adopt_in(&dir, &app, entry).unwrap().is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), entry);
        assert_eq!(imp::adopt_in(&dir, &app, entry).unwrap(), None, "already NeoToolbox");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
