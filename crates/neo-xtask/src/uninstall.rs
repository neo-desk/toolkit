//! What an app leaves on the computer, and taking it away: for the Neo
//! Installer's Uninstall and Reinstall, and `neo uninstall`.
//!
//! An app can have been put on a computer three ways: from a release by the
//! Installer or `neo install`, built from source with `cargo xtask install`,
//! or, before the apps had their own repositories, from the one Neo
//! repository, under its earlier name (`Neo Files.app`). All three put it in
//! the same places, apart from the name, so what is found here covers each.
//!
//! What is found comes in two kinds. The app itself ([`Kind::App`]): its
//! program or bundle, menu entry, icons, startup item, the notes of which
//! build it is, and its caches, which it makes again. Its settings and data
//! ([`Kind::Data`]): its own settings file and what it keeps of its own,
//! such as Apollo's memory and its key, Files' bookmarks or NeoShell's
//! reminders. Those go only when asked. Nothing outside Neo's own folders
//! is touched: not the user's documents, pictures or recordings, and not
//! the settings every Neo app shares (`neo.toml`, the appearance).

use std::path::{Path, PathBuf};
use std::process::Command;

use neo_desktop::config_dir;

use crate::catalog::Listing;

/// The two kinds of thing an app leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The app: removed by every uninstall.
    App,
    /// Its settings and what it keeps: removed only when asked.
    Data,
}

/// Where something an app left is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Path(PathBuf),
    /// An item in the system's keychain or keyring.
    Secret { service: &'static str, account: &'static str },
}

/// One thing an app left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    pub place: Place,
    pub kind: Kind,
    /// What it is, in a few words: `the app`, `its bookmarks`.
    pub what: &'static str,
}

impl Trace {
    /// Where it is, as it is shown: a path with the home folder as `~`.
    pub fn shown(&self, home: &Path) -> String {
        match &self.place {
            Place::Path(p) => match p.strip_prefix(home) {
                Ok(rest) => format!("~/{}", rest.display()),
                Err(_) => p.display().to_string(),
            },
            Place::Secret { service, .. } => format!("the key {service} in the keychain"),
        }
    }
}

/// The systems whose layouts differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    Mac,
    Linux,
    Windows,
}

/// Where things are on this computer: the folders each layout uses. Made
/// with [`Places::here`]; tests make their own, under a temporary folder.
#[derive(Clone, Debug)]
pub struct Places {
    pub system: System,
    pub home: PathBuf,
    /// Neo's settings folder: [`neo_desktop::config_dir`].
    pub config: PathBuf,
    /// Folders an app bundle can be in, on a Mac.
    pub app_folders: Vec<PathBuf>,
    /// Where `cargo install` puts programs.
    pub cargo_bin: PathBuf,
    /// Linux: `PREFIX`, else `~/.local`.
    pub prefix: PathBuf,
    /// Linux: `$XDG_CONFIG_HOME`, else `~/.config`.
    pub xdg_config: PathBuf,
    /// Linux: `$XDG_CACHE_HOME`, else `~/.cache`. Windows: `%LOCALAPPDATA%`.
    pub cache: PathBuf,
    /// Windows: `%LOCALAPPDATA%\Programs\Neo`.
    pub programs: PathBuf,
    /// Windows: the Start menu's Neo folder.
    pub start_menu: PathBuf,
}

impl Places {
    pub fn here() -> Self {
        let home = neo_desktop::fs::home_dir();
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let system = if cfg!(target_os = "macos") {
            System::Mac
        } else if cfg!(windows) {
            System::Windows
        } else {
            System::Linux
        };
        let local = env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData/Local"));
        Places {
            system,
            config: config_dir(),
            app_folders: vec![home.join("Applications"), PathBuf::from("/Applications"), PathBuf::from("/Applications/Utilities")],
            cargo_bin: env("CARGO_HOME").unwrap_or_else(|| home.join(".cargo")).join("bin"),
            prefix: env("PREFIX").unwrap_or_else(|| home.join(".local")),
            xdg_config: env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            cache: if system == System::Windows { local.clone() } else { env("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache")) },
            programs: local.join("Programs").join("Neo"),
            start_menu: env("APPDATA").unwrap_or_else(|| home.join("AppData/Roaming")).join(r"Microsoft\Windows\Start Menu\Programs\Neo"),
            home,
        }
    }
}

/// What each app keeps of its own in Neo's settings folder, besides its
/// settings file, as each app's code names it.
fn own_data(bin: &str) -> &'static [(&'static str, &'static str)] {
    match bin {
        "neo-apollo" => &[("apollo", "its memory")],
        "neo-files" => &[("apps/files-bookmarks", "its bookmarks"), ("apps/files-views", "how it shows each folder")],
        "neo-launcher" => &[("launcher-history", "the apps you open most"), ("launcher.conf", "its older settings")],
        "neo-shell" => &[("reminders", "its reminders"), ("windowing.before", "where windows were"), ("shell.port", "its connection note")],
        "neo-settings" => &[("wallpaper", "your wallpaper copy")],
        "neo-recorder" => &[("recorder.conf", "its older settings")],
        "neo-code" => &[("neo-code", "its editor settings"), ("apps/neo-code-folder", "the folder last open"), ("apps/neo-code-servers.conf", "its language servers")],
        _ => &[],
    }
}

/// The caches an app makes, which it makes again.
fn caches(bin: &str, at: &Places) -> Vec<PathBuf> {
    // The indexes of the disks are NeoDisk's, NeoShell's and Apollo's alike:
    // they go with any of them, and whichever is left makes them again.
    let index = ("org.neo.Index", "neo-index", "Neo/index");
    let made: &[(&str, &str, &str)] = match bin {
        "neo-files" => &[("org.neo.Files", "neo-files", "NeoFiles")],
        "neo-disk" => &[("org.neo.Disk", "neo-disk", "NeoDisk"), index],
        "neo-shell" | "neo-apollo" => &[index],
        _ => &[],
    };
    made.iter()
        .map(|(mac, linux, windows)| match at.system {
            System::Mac => at.home.join("Library/Caches").join(mac),
            System::Linux => at.cache.join(linux),
            System::Windows => at.cache.join(windows),
        })
        .collect()
}

/// The bundle identifier an app bundle's Info.plist gives.
fn bundle_id(bundle: &Path) -> Option<String> {
    let plist = std::fs::read_to_string(bundle.join("Contents/Info.plist")).ok()?;
    let after = &plist[plist.find("<key>CFBundleIdentifier</key>")? + "<key>CFBundleIdentifier</key>".len()..];
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")?;
    Some(after[start..start + end].trim().to_owned())
}

/// Every bundle of the app on a Mac, whatever it is called: found by its
/// identifier, so `Neo Files.app` from before the rename is found as well.
fn bundles(listing: &Listing, at: &Places) -> Vec<PathBuf> {
    bundles_of(listing.app.id, at)
}

/// Every bundle in the Mac's app folders whose Info.plist names `id`.
pub(crate) fn bundles_of(id: &str, at: &Places) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for folder in &at.app_folders {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "app") && bundle_id(&path).as_deref() == Some(id) && !found.contains(&path) {
                found.push(path);
            }
        }
    }
    found
}

/// Everything `listing`'s app has left on this computer that is still there.
pub fn traces(listing: &Listing, at: &Places) -> Vec<Trace> {
    let app = &listing.app;
    let mut out = Vec::new();
    let mut add = |path: PathBuf, kind: Kind, what: &'static str| {
        if path.symlink_metadata().is_ok() && !out.iter().any(|t: &Trace| t.place == Place::Path(path.clone())) {
            out.push(Trace { place: Place::Path(path), kind, what });
        }
    };
    match at.system {
        System::Mac => {
            for b in bundles(listing, at) {
                add(b, Kind::App, "the app");
            }
            add(at.home.join("Library/LaunchAgents").join(format!("{}.plist", app.id)), Kind::App, "its startup item");
            add(at.home.join("Library/Saved Application State").join(format!("{}.savedState", app.id)), Kind::App, "its saved windows");
            add(at.home.join("Library/Preferences").join(format!("{}.plist", app.id)), Kind::Data, "its macOS preferences");
        }
        System::Linux => {
            add(at.prefix.join("bin").join(app.bin), Kind::App, "the app");
            add(at.prefix.join("share/applications").join(format!("{}.desktop", app.id)), Kind::App, "its menu entry");
            for px in crate::icons::SIZES {
                add(at.prefix.join(format!("share/icons/hicolor/{px}x{px}/apps/{}.png", app.id)), Kind::App, "its icon");
            }
            add(at.xdg_config.join("autostart").join(format!("{}.desktop", app.id)), Kind::App, "its startup item");
        }
        System::Windows => {
            add(at.programs.join(format!("{}.exe", app.bin)), Kind::App, "the app");
            add(at.programs.join(format!("{}.exe.old", app.bin)), Kind::App, "the copy an update replaced");
            add(at.programs.join(format!("{}.ico", app.bin)), Kind::App, "its icon");
            add(at.start_menu.join(format!("{}.lnk", app.name)), Kind::App, "its Start menu shortcut");
            add(at.start_menu.join(format!("{}.lnk", app.former)), Kind::App, "its Start menu shortcut");
        }
    }
    // What comes with it, beside its program: inside the bundle on a Mac.
    for helper in listing.helpers {
        match at.system {
            System::Mac => {}
            System::Linux => add(at.prefix.join("bin").join(helper), Kind::App, "the program that comes with it"),
            System::Windows => {
                add(at.programs.join(format!("{helper}.exe")), Kind::App, "the program that comes with it");
                add(at.programs.join(format!("{helper}.exe.old")), Kind::App, "the copy an update replaced");
            }
        }
    }
    // A copy put in place with `cargo install`, with what comes with it.
    for bin in std::iter::once(app.bin).chain(listing.helpers.iter().copied()) {
        let exe = if at.system == System::Windows { format!("{bin}.exe") } else { bin.to_owned() };
        add(at.cargo_bin.join(exe), Kind::App, "a copy built with cargo");
    }
    // The notes of which build it is, and of what updating has done.
    for bin in std::iter::once(app.bin).chain(listing.helpers.iter().copied()) {
        for note in ["build", "installed", "told", "lock"] {
            add(at.config.join("updates").join(format!("{bin}.{note}")), Kind::App, "its version notes");
        }
    }
    for c in caches(app.bin, at) {
        add(c, Kind::App, "its cache");
    }
    add(at.config.join("apps").join(format!("{}.toml", app.bin)), Kind::Data, "its settings");
    add(at.config.join("apps").join(format!("{}.toml", listing.short())), Kind::Data, "its settings");
    for (rel, what) in own_data(app.bin) {
        add(at.config.join(rel), Kind::Data, what);
    }
    if app.bin == "neo-apollo" && at.system != System::Windows && secret_exists("org.neo.Apollo", "memory", at.system) {
        out.push(Trace { place: Place::Secret { service: "org.neo.Apollo", account: "memory" }, kind: Kind::Data, what: "the key to its memory" });
    }
    out
}

fn secret_exists(service: &str, account: &str, system: System) -> bool {
    if cfg!(test) {
        return false;
    }
    let ok = |c: &mut Command| c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success());
    match system {
        System::Mac => ok(Command::new("/usr/bin/security").args(["find-generic-password", "-s", service, "-a", account])),
        System::Linux => ok(Command::new("secret-tool").args(["lookup", "service", service, "account", account])),
        System::Windows => false,
    }
}

fn forget_secret(service: &str, account: &str, system: System) -> Result<(), String> {
    let status = match system {
        System::Mac => Command::new("/usr/bin/security").args(["delete-generic-password", "-s", service, "-a", account]).output(),
        System::Linux => Command::new("secret-tool").args(["clear", "service", service, "account", account]).output(),
        System::Windows => return Ok(()),
    };
    match status {
        Ok(o) if o.status.success() => Ok(()),
        _ => Err(format!("could not remove the key {service} from the keychain")),
    }
}

/// Removes `traces`, leaving those of [`Kind::Data`] unless `with_data`.
/// Goes on past one that cannot be removed, and says which were not.
pub fn remove(traces: &[Trace], with_data: bool, system: System) -> Result<Vec<Trace>, String> {
    let mut removed = Vec::new();
    let mut failed = Vec::new();
    for t in traces.iter().filter(|t| with_data || t.kind == Kind::App) {
        let done = match &t.place {
            Place::Path(p) => {
                let meta = p.symlink_metadata();
                match meta {
                    Ok(m) if m.is_dir() => std::fs::remove_dir_all(p).map_err(|e| format!("{}: {e}", p.display())),
                    Ok(_) => std::fs::remove_file(p).map_err(|e| format!("{}: {e}", p.display())),
                    Err(_) => Ok(()),
                }
            }
            Place::Secret { service, account } => forget_secret(service, account, system),
        };
        match done {
            Ok(()) => removed.push(t.clone()),
            Err(e) => failed.push(e),
        }
    }
    if failed.is_empty() { Ok(removed) } else { Err(format!("could not remove {}", failed.join("; "))) }
}

/// Stops the app if it is running: its background copies would otherwise
/// put their startup item and notes back.
pub fn stop(listing: &Listing) {
    // Never this program itself, when the Installer reinstalls itself.
    let me = std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()));
    if me.as_deref() == Some(listing.app.bin) {
        return;
    }
    // What comes with it too, such as Neo Flow's runtime, which would go
    // on running the flows.
    for bin in std::iter::once(listing.app.bin).chain(listing.helpers.iter().copied()) {
        if cfg!(windows) {
            let _ = neo_desktop::command("taskkill").args(["/IM", &format!("{bin}.exe")]).output();
        } else {
            // SIGTERM: the app is asked to end, as when the computer shuts down.
            let _ = Command::new("pkill").args(["-x", bin]).output();
        }
    }
}

/// Has the system forget the menu entries and bundles that were removed.
pub fn refresh(removed: &[Trace], at: &Places) {
    match at.system {
        System::Linux => {
            let _ = Command::new("update-desktop-database").arg(at.prefix.join("share/applications")).output();
        }
        System::Mac => {
            let lsregister = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
            for t in removed {
                if let Place::Path(p) = &t.place
                    && p.extension().is_some_and(|e| e == "app")
                {
                    let _ = Command::new(lsregister).arg("-u").arg(p).output();
                }
            }
        }
        System::Windows => {}
    }
}

/// Takes `listing`'s app off this computer: stops it, removes everything of
/// it, its settings and data too when `with_data`, and tells the system.
/// Says what was removed.
pub fn uninstall(listing: &Listing, with_data: bool) -> Result<Vec<Trace>, String> {
    let at = Places::here();
    stop(listing);
    let found = traces(listing, &at);
    let removed = remove(&found, with_data, at.system);
    refresh(removed.as_deref().unwrap_or_default(), &at);
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog;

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

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn bundle(path: &Path, id: &str) {
        put(&path.join("Contents/Info.plist"), &format!("<plist><dict><key>CFBundleExecutable</key><string>x</string>\n<key>CFBundleIdentifier</key><string>{id}</string></dict></plist>"));
        put(&path.join("Contents/MacOS/x"), "program");
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("neo-uninstall-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    // Paths are shown as a Mac writes them.
    #[cfg(unix)]
    #[test]
    fn on_a_mac_every_copy_of_the_app_goes_and_its_data_only_when_asked() {
        let root = temp("mac");
        let at = places(&root, System::Mac);
        let files = catalog::find("files").unwrap();
        let h = &at.home;
        // Installed from a release, built from source before the rename, a
        // dragged copy, and someone else's app called Files.
        bundle(&h.join("Applications/Files.app"), "org.neo.Files");
        bundle(&h.join("Applications/Neo Files.app"), "org.neo.Files");
        bundle(&root.join("Applications/Files copy.app"), "org.neo.Files");
        bundle(&root.join("Applications/Files.app"), "com.example.Files");
        put(&h.join(".cargo/bin/neo-files"), "program");
        put(&h.join("Library/Caches/org.neo.Files/frames/a.png"), "frame");
        put(&at.config.join("updates/neo-files.build"), "version = \"0.1.0\"");
        put(&at.config.join("apps/neo-files.toml"), "[updates]");
        put(&at.config.join("apps/files-bookmarks"), "~/Documents");
        put(&at.config.join("neo.toml"), "shared by every app");
        put(&at.config.join("apps/neo-photos.toml"), "another app's");
        put(&h.join("Documents/report.txt"), "the user's own");

        let found = traces(files, &at);
        let shown: Vec<_> = found.iter().map(|t| (t.shown(h), t.kind)).collect();
        assert!(shown.contains(&("~/Applications/Files.app".into(), Kind::App)));
        assert!(shown.contains(&("~/Applications/Neo Files.app".into(), Kind::App)), "the bundle from before the rename");
        assert!(found.iter().any(|t| t.place == Place::Path(root.join("Applications/Files copy.app"))));
        assert!(!found.iter().any(|t| t.place == Place::Path(root.join("Applications/Files.app"))), "another app with the same name is not Neo's");
        assert!(shown.contains(&("~/.config/neo/apps/files-bookmarks".into(), Kind::Data)));
        assert_eq!(found.len(), 8, "{shown:?}");

        let removed = remove(&found, false, at.system).unwrap();
        assert_eq!(removed.len(), 6);
        assert!(!h.join("Applications/Files.app").exists() && !h.join("Applications/Neo Files.app").exists() && !h.join(".cargo/bin/neo-files").exists());
        assert!(!h.join("Library/Caches/org.neo.Files").exists() && !at.config.join("updates/neo-files.build").exists());
        assert!(at.config.join("apps/neo-files.toml").exists() && at.config.join("apps/files-bookmarks").exists(), "settings stay unless asked");
        assert!(root.join("Applications/Files.app").exists());

        let rest = traces(files, &at);
        assert!(rest.iter().all(|t| t.kind == Kind::Data));
        remove(&rest, true, at.system).unwrap();
        assert!(traces(files, &at).is_empty());
        for kept in [at.config.join("neo.toml"), at.config.join("apps/neo-photos.toml"), h.join("Documents/report.txt")] {
            assert!(kept.exists(), "{} is left alone", kept.display());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn on_linux_the_program_menu_entry_icons_and_startup_item_go() {
        let root = temp("linux");
        let at = places(&root, System::Linux);
        let apollo = catalog::find("apollo").unwrap();
        let h = &at.home;
        put(&h.join(".local/bin/neo-apollo"), "program");
        put(&h.join(".local/share/applications/org.neo.Apollo.desktop"), "[Desktop Entry]");
        put(&h.join(".local/share/icons/hicolor/48x48/apps/org.neo.Apollo.png"), "icon");
        put(&h.join(".config/autostart/org.neo.Apollo.desktop"), "[Desktop Entry]");
        put(&at.config.join("apollo/memory.db"), "encrypted");
        put(&at.config.join("apollo/key"), "key");
        put(&at.config.join("apps/neo-apollo.toml"), "[model]");
        put(&h.join(".local/bin/neo-files"), "another app");

        let found = traces(apollo, &at);
        assert_eq!(found.iter().filter(|t| t.kind == Kind::App).count(), 4, "{found:?}");
        assert_eq!(found.iter().filter(|t| t.kind == Kind::Data).map(|t| t.what).collect::<Vec<_>>(), ["its settings", "its memory"]);
        remove(&found, true, at.system).unwrap();
        assert!(traces(apollo, &at).is_empty());
        assert!(h.join(".local/bin/neo-files").exists() && h.join(".local/share/applications").is_dir());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn neo_flows_runtime_goes_with_it_everywhere() {
        let flow = catalog::find("flow-editor").unwrap();
        let root = temp("flow-linux");
        let at = places(&root, System::Linux);
        put(&at.prefix.join("bin/neo-flow-editor"), "program");
        put(&at.prefix.join("bin/neo-flow"), "runtime");
        put(&at.cargo_bin.join("neo-flow"), "built with cargo");
        put(&at.config.join("updates/neo-flow.build"), "version = \"0.1.0\"");
        let found = traces(flow, &at);
        for p in [at.prefix.join("bin/neo-flow"), at.cargo_bin.join("neo-flow"), at.config.join("updates/neo-flow.build")] {
            assert!(found.iter().any(|t| t.place == Place::Path(p.clone()) && t.kind == Kind::App), "{} {found:?}", p.display());
        }
        remove(&found, false, at.system).unwrap();
        assert!(!at.prefix.join("bin/neo-flow").exists());
        std::fs::remove_dir_all(root).unwrap();

        let root = temp("flow-windows");
        let at = places(&root, System::Windows);
        put(&at.programs.join("neo-flow-editor.exe"), "program");
        put(&at.programs.join("neo-flow.exe"), "runtime");
        put(&at.programs.join("neo-flow.exe.old"), "replaced runtime");
        let found = traces(flow, &at);
        assert!(found.iter().any(|t| t.place == Place::Path(at.programs.join("neo-flow.exe"))));
        assert!(found.iter().any(|t| t.place == Place::Path(at.programs.join("neo-flow.exe.old"))));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn on_windows_the_program_icon_and_both_shortcuts_go() {
        let root = temp("windows");
        let at = places(&root, System::Windows);
        let term = catalog::find("terminal").unwrap();
        put(&at.programs.join("neo-terminal.exe"), "program");
        put(&at.programs.join("neo-terminal.ico"), "icon");
        put(&at.start_menu.join("NeoTerm.lnk"), "shortcut");
        put(&at.start_menu.join("Neo Terminal.lnk"), "older shortcut");
        put(&at.programs.join("neo-files.exe"), "another app");
        let found = traces(term, &at);
        assert_eq!(found.len(), 4, "{found:?}");
        remove(&found, false, at.system).unwrap();
        assert!(traces(term, &at).is_empty() && at.programs.join("neo-files.exe").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod console_tests {
    /// A Neo app on Windows has no console, so every console program it
    /// starts with a plain `Command` opens a terminal window of its own:
    /// one for each download while NeoToolbox updates. What it starts
    /// while installing, updating or removing goes through
    /// `neo_desktop::command`, which opens none.
    #[test]
    fn what_installing_and_updating_start_opens_no_terminal_window() {
        let sources = [
            ("neo-desktop/src/update.rs", include_str!("../../neo-desktop/src/update.rs")),
            ("neo-xtask/src/uninstall.rs", include_str!("uninstall.rs")),
            ("neo-xtask/src/platform.rs", include_str!("platform.rs")),
        ];
        for (file, text) in sources {
            for program in ["crate::fs::tool(\"curl\")", "\"taskkill\"", "\"powershell\"", "program)"] {
                let plain = format!("Command::new({program}");
                assert!(!text.contains(&plain), "{file} starts {program} with a plain Command, which opens a terminal window on Windows");
            }
        }
    }
}
