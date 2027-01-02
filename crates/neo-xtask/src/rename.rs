//! When an app's shown name changes, a copy installed under the old name
//! takes the new one the first time the new program runs. An update only
//! replaces the program, so the bundle, the menu entry or the Start menu
//! shortcut around it keep the old name until then. The program, its app ID
//! and its settings stay as they were.

use std::path::{Path, PathBuf};

use crate::AppInfo;
use crate::uninstall::{Places, System};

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

/// Copies of the app left beside the one that runs from `exe`, from
/// before it took its current name: on a Mac, a bundle of the app (its
/// Info.plist names the app's ID) called by its former name, such as
/// `Installer.app` dragged in from an older disk image, or by its current
/// name when the running copy is the one under the former name; on
/// Windows, the Start menu shortcut under the former name once the one
/// under the current name is there too. Linux keeps the app's menu entry
/// under its ID, which [`adopt_name`] renames, so nothing is left there.
/// Only the app's own copies, and only those two names: nothing else is
/// looked at.
pub fn leftovers(app: &AppInfo, exe: &Path, at: &Places) -> Vec<PathBuf> {
    if app.former == app.name {
        return Vec::new();
    }
    match at.system {
        System::Mac => {
            let Some(running) = bundle_of(exe) else { return Vec::new() };
            let names = [format!("{}.app", app.former), format!("{}.app", app.name)];
            crate::uninstall::bundles_of(app.id, at)
                .into_iter()
                .filter(|b| !same(b, &running) && b.file_name().is_some_and(|n| names.iter().any(|m| n == m.as_str())))
                .collect()
        }
        System::Windows => {
            let old = at.start_menu.join(format!("{}.lnk", app.former));
            (old.exists() && at.start_menu.join(format!("{}.lnk", app.name)).exists()).then_some(old).into_iter().collect()
        }
        System::Linux => Vec::new(),
    }
}

/// The bundle a program runs from, if it runs from one.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && bundle.extension()? == "app").then(|| bundle.to_path_buf())
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Clears away the [`leftovers`] beside the copy that runs from `exe`:
/// a Mac bundle goes to the Trash, where it can be got back, and Launch
/// Services forgets it, so Launchpad and Spotlight stop showing it; a
/// Windows shortcut is removed. Says what was done. Run before
/// [`adopt_name`], so that the running copy can then take the current
/// name where the left copy had it.
pub fn clear_leftovers(app: &AppInfo, exe: &Path) -> Result<Vec<String>, String> {
    clear_in(app, exe, &Places::here())
}

/// The same, for the places `at`.
pub fn clear_in(app: &AppInfo, exe: &Path, at: &Places) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for left in leftovers(app, exe, at) {
        let result = match at.system {
            System::Mac => to_trash(&left, &at.home.join(".Trash")).map(|to| {
                forget_bundle(&left);
                format!("moved {} to the Trash, as {}", left.display(), to.display())
            }),
            _ => std::fs::remove_file(&left).map(|()| format!("removed {}", left.display())).map_err(|e| format!("{}: {e}", left.display())),
        };
        match result {
            Ok(what) => done.push(what),
            Err(e) => failed.push(e),
        }
    }
    if failed.is_empty() { Ok(done) } else { Err(format!("could not clear away {}", failed.join("; "))) }
}

/// Moves `path` into `trash` under its own name, or with a number added
/// when the Trash has one by that name already, as the Finder does.
fn to_trash(path: &Path, trash: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(trash).map_err(|e| format!("{}: {e}", trash.display()))?;
    let name = path.file_name().ok_or("no name")?.to_string_lossy().into_owned();
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_owned(), format!(".{e}")),
        None => (name.clone(), String::new()),
    };
    let mut to = trash.join(&name);
    let mut n = 2;
    while to.symlink_metadata().is_ok() {
        to = trash.join(format!("{stem} {n}{ext}"));
        n += 1;
    }
    std::fs::rename(path, &to).map_err(|e| format!("move {} to {}: {e}", path.display(), to.display()))?;
    Ok(to)
}

fn forget_bundle(bundle: &Path) {
    if cfg!(target_os = "macos") {
        let lsregister = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
        let _ = std::process::Command::new(lsregister).arg("-u").arg(bundle).output();
    }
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
            // macOS goes on naming the path this was started from: what
            // updating notes, installs and starts again is here now.
            if let Some(bin) = exe.file_name() {
                neo_desktop::update::program_moved_to(&to.join("Contents/MacOS").join(bin));
            }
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

    fn places(root: &Path, system: System) -> Places {
        let home = root.join("home");
        Places {
            system,
            config: home.join(".config/neo"),
            app_folders: vec![home.join("Applications"), root.join("Applications")],
            cargo_bin: home.join(".cargo/bin"),
            prefix: home.join(".local"),
            xdg_config: home.join(".config"),
            cache: home.join(".cache"),
            programs: home.join("AppData/Local/Programs/Neo"),
            start_menu: home.join("Start Menu/Neo"),
            home,
        }
    }

    fn bundle(path: &Path, id: &str, name: &str) -> PathBuf {
        std::fs::create_dir_all(path.join("Contents/MacOS")).unwrap();
        std::fs::write(path.join("Contents/Info.plist"), format!("<dict><key>CFBundleName</key><string>{name}</string><key>CFBundleIdentifier</key><string>{id}</string></dict>")).unwrap();
        let exe = path.join("Contents/MacOS/neo-installer");
        std::fs::write(&exe, "program").unwrap();
        exe
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("neo-leftovers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn on_a_mac_the_old_installer_goes_to_the_trash_and_nothing_else_does() {
        let root = temp("mac");
        let at = places(&root, System::Mac);
        let app = crate::catalog::find("neo-installer").unwrap().app;
        // NeoToolbox from the disk image, the Installer dragged in before
        // the rename, one in the home folder's Applications too, someone
        // else's app called Installer, and a copy the user made.
        let exe = bundle(&root.join("Applications/NeoToolbox.app"), "org.neo.Installer", "NeoToolbox");
        bundle(&root.join("Applications/Installer.app"), "org.neo.Installer", "Installer");
        bundle(&at.home.join("Applications/Installer.app"), "org.neo.Installer", "Installer");
        bundle(&at.home.join("Applications/NeoToolbox copy.app"), "org.neo.Installer", "NeoToolbox");
        let theirs = root.join("Applications/Utilities");
        bundle(&at.home.join("Applications/Other/Installer.app"), "org.neo.Installer", "Installer");
        std::fs::create_dir_all(&theirs).unwrap();
        let mut at = at;
        at.app_folders.push(theirs.clone());
        bundle(&theirs.join("Installer.app"), "com.example.Installer", "Installer");

        let left = leftovers(&app, &exe, &at);
        assert_eq!(left.len(), 2, "{left:?}");
        let done = clear_in(&app, &exe, &at).unwrap();
        assert_eq!(done.len(), 2, "{done:?}");
        assert!(!root.join("Applications/Installer.app").exists() && !at.home.join("Applications/Installer.app").exists());
        assert!(at.home.join(".Trash/Installer.app/Contents/Info.plist").exists() && at.home.join(".Trash/Installer 2.app/Contents/Info.plist").exists(), "in the Trash, where it can be got back");
        for kept in [root.join("Applications/NeoToolbox.app"), at.home.join("Applications/NeoToolbox copy.app"), theirs.join("Installer.app"), at.home.join("Applications/Other/Installer.app")] {
            assert!(kept.exists(), "{} is left alone", kept.display());
        }
        assert!(leftovers(&app, &exe, &at).is_empty(), "nothing more to clear");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn on_a_mac_the_copy_that_runs_is_kept_even_under_the_old_name() {
        let root = temp("mac-old");
        let at = places(&root, System::Mac);
        let app = crate::catalog::find("neo-installer").unwrap().app;
        // The Installer updated itself to this version, beside an older
        // NeoToolbox from the disk image: this one stays, and takes the name.
        let exe = bundle(&root.join("Applications/Installer.app"), "org.neo.Installer", "Installer");
        bundle(&root.join("Applications/NeoToolbox.app"), "org.neo.Installer", "NeoToolbox");
        assert_eq!(leftovers(&app, &exe, &at), vec![root.join("Applications/NeoToolbox.app")]);
        clear_in(&app, &exe, &at).unwrap();
        assert!(exe.exists() && !root.join("Applications/NeoToolbox.app").exists());
        assert_eq!(renamed_bundle(&exe, app.name), Some((root.join("Applications/Installer.app"), root.join("Applications/NeoToolbox.app"))), "free to take the name now");
        // A plain program, not in a bundle: nothing is cleared.
        assert!(leftovers(&app, &root.join("home/.local/bin/neo-installer"), &at).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn on_windows_the_old_shortcut_goes_once_the_new_one_is_there() {
        let root = temp("windows");
        let at = places(&root, System::Windows);
        let app = crate::catalog::find("neo-installer").unwrap().app;
        let exe = at.programs.join("neo-installer.exe");
        std::fs::create_dir_all(&at.start_menu).unwrap();
        std::fs::write(at.start_menu.join("Installer.lnk"), "shortcut").unwrap();
        assert!(leftovers(&app, &exe, &at).is_empty(), "alone, it is renamed instead");
        std::fs::write(at.start_menu.join("NeoToolbox.lnk"), "shortcut").unwrap();
        std::fs::write(at.start_menu.join("NeoCap.lnk"), "another app's").unwrap();
        assert_eq!(clear_in(&app, &exe, &at).unwrap().len(), 1);
        assert!(!at.start_menu.join("Installer.lnk").exists() && at.start_menu.join("NeoToolbox.lnk").exists() && at.start_menu.join("NeoCap.lnk").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_app_that_was_never_renamed_has_nothing_left() {
        let root = temp("flow");
        let at = places(&root, System::Mac);
        let flow = crate::catalog::find("flow-editor").unwrap().app;
        let exe = root.join("Applications/Neo Flow.app/Contents/MacOS/neo-flow-editor");
        assert!(leftovers(&flow, &exe, &at).is_empty());
        assert!(leftovers(&crate::catalog::find("neo-installer").unwrap().app, &exe, &places(&root, System::Linux)).is_empty(), "Linux keeps one entry, by ID");
    }
}
