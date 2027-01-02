//! Every Neo app, with the repository it is released from: what the Neo
//! Installer lists and `neo apps` prints.
//!
//! Each app's repository says what it is in its own `xtask` (its
//! [`AppInfo`]) and `dist/applications` (its menu entry); the entries here
//! are copies of those, kept in `catalog/`, for installing an app that is
//! not on this computer yet. A new app is added here as well as in its own
//! repository.

use neo_theme::{Color, icons};

use crate::AppInfo;

/// One app the Installer knows.
#[derive(Clone, Copy, Debug)]
pub struct Listing {
    pub app: AppInfo,
    /// The GitHub repository it is released from.
    pub repo: &'static str,
    /// Its freedesktop.org menu entry, as its repository has it.
    pub entry: &'static str,
    /// The systems it is made for, as release file names begin
    /// (`linux`); none for every system.
    pub only_on: &'static [&'static str],
    /// Programs its release carries beside it, installed next to it with
    /// no menu entry of their own: Neo Flow's runtime, `neo-flow`.
    pub helpers: &'static [&'static str],
}

impl Listing {
    /// What it does, in a line: the menu entry's comment.
    pub fn about(&self) -> &'static str {
        self.field("Comment").unwrap_or("")
    }

    /// The kind of app it is: the menu entry's generic name, `File Manager`.
    pub fn kind(&self) -> &'static str {
        self.field("GenericName").unwrap_or("")
    }

    /// Whether it is made for `platform`, as releases name it: `linux-x86_64`.
    pub fn runs_on(&self, platform: &str) -> bool {
        self.only_on.is_empty() || self.only_on.iter().any(|os| platform.split('-').next() == Some(os))
    }

    /// Its short name, as `neo run` and the settings files have it: `files`.
    pub fn short(&self) -> &'static str {
        self.app.bin.strip_prefix("neo-").unwrap_or(self.app.bin)
    }

    fn field(&self, key: &str) -> Option<&'static str> {
        self.entry.lines().find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('='))).map(str::trim)
    }
}

/// The app `name` names: its short name (`files`), its program (`neo-files`)
/// or its name as shown (`Files`, `system monitor`), in any case.
pub fn find(name: &str) -> Option<&'static Listing> {
    let name = name.trim();
    ALL.iter().find(|l| l.short().eq_ignore_ascii_case(name) || l.app.bin.eq_ignore_ascii_case(name) || l.app.name.eq_ignore_ascii_case(name))
}

/// The apps made for this computer's system, in the order the Installer
/// shows them: every one but those made only for another (NeoBar, which is
/// Neo's own Linux desktop's).
pub fn here() -> impl Iterator<Item = &'static Listing> {
    let platform = neo_desktop::update::platform();
    ALL.iter().filter(move |l| l.runs_on(&platform))
}

const fn listing(app: AppInfo, repo: &'static str, entry: &'static str) -> Listing {
    Listing { app, repo, entry, only_on: &[], helpers: &[] }
}

const fn listing_on(only_on: &'static [&'static str], app: AppInfo, repo: &'static str, entry: &'static str) -> Listing {
    Listing { app, repo, entry, only_on, helpers: &[] }
}

const fn listing_with(helpers: &'static [&'static str], app: AppInfo, repo: &'static str, entry: &'static str) -> Listing {
    Listing { app, repo, entry, only_on: &[], helpers }
}

/// Every Neo app, in the order the Installer shows them.
pub const ALL: &[Listing] = &[
    listing(
        AppInfo {
            bin: "neo-files",
            id: "org.neo.Files",
            name: "Files",
            former: "Neo Files",
            glyph: icons::FOLDER,
            top: Color::hex(0x6E88EC),
            bottom: Color::hex(0x3F5BC4),
            ink: Color::WHITE,
            background: false,
        },
        "https://github.com/neo-desk/files",
        include_str!("../catalog/org.neo.Files.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-code",
            id: "org.neo.Code",
            name: "NeoCode",
            former: "Neo Code",
            glyph: icons::CODE,
            top: Color::hex(0x2F3542),
            bottom: Color::hex(0x14171C),
            ink: Color::hex(0x889FEC),
            background: false,
        },
        "https://github.com/neo-desk/code",
        include_str!("../catalog/org.neo.Code.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-terminal",
            id: "org.neo.Terminal",
            name: "NeoTerm",
            former: "Neo Terminal",
            glyph: icons::SQUARE_TERMINAL,
            top: Color::hex(0x3A383B),
            bottom: Color::hex(0x161516),
            ink: Color::hex(0xA9DC76),
            background: false,
        },
        "https://github.com/neo-desk/terminal",
        include_str!("../catalog/org.neo.Terminal.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-photos",
            id: "org.neo.Photos",
            name: "Photos",
            former: "Neo Photos",
            glyph: icons::IMAGE,
            top: Color::hex(0xFFD866),
            bottom: Color::hex(0xE08A2E),
            ink: Color::WHITE,
            background: false,
        },
        "https://github.com/neo-desk/photos",
        include_str!("../catalog/org.neo.Photos.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-videos",
            id: "org.neo.Videos",
            name: "Videos",
            former: "Neo Videos",
            glyph: icons::CLAPPERBOARD,
            top: Color::hex(0xAB9DF2),
            bottom: Color::hex(0x6A55C9),
            ink: Color::WHITE,
            background: false,
        },
        "https://github.com/neo-desk/videos",
        include_str!("../catalog/org.neo.Videos.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-calculator",
            id: "org.neo.Calculator",
            name: "NeoCal",
            former: "Neo Calculator",
            glyph: icons::CALCULATOR,
            top: Color::hex(0xF79A6C),
            bottom: Color::hex(0xC0533B),
            ink: Color::WHITE,
            background: false,
        },
        "https://github.com/neo-desk/calculator",
        include_str!("../catalog/org.neo.Calculator.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-recorder",
            id: "org.neo.Recorder",
            name: "NeoCap",
            former: "Neo Recorder",
            glyph: icons::VIDEO,
            top: Color::hex(0xFF7A9C),
            bottom: Color::hex(0xC0443A),
            ink: Color::WHITE,
            background: true,
        },
        "https://github.com/neo-desk/recorder",
        include_str!("../catalog/org.neo.Recorder.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-apollo",
            id: "org.neo.Apollo",
            name: "Apollo",
            former: "Apollo",
            glyph: icons::SPARKLES,
            top: Color::hex(0xFFC857),
            bottom: Color::hex(0xE0731D),
            ink: Color::WHITE,
            background: true,
        },
        "https://github.com/neo-desk/apollo",
        include_str!("../catalog/org.neo.Apollo.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-monitor",
            id: "org.neo.Monitor",
            name: "System Monitor",
            former: "Neo System Monitor",
            glyph: icons::ACTIVITY,
            top: Color::hex(0x35B3A2),
            bottom: Color::hex(0x16706A),
            ink: Color::WHITE,
            background: false,
        },
        "https://github.com/neo-desk/monitor",
        include_str!("../catalog/org.neo.Monitor.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-disk",
            id: "org.neo.Disk",
            name: "NeoDisk",
            former: "NeoDisk",
            glyph: icons::HARD_DRIVE,
            top: Color::hex(0x7BC96F),
            bottom: Color::hex(0x2E7D4F),
            ink: Color::WHITE,
            background: false,
        },
        "https://github.com/neo-desk/disk",
        include_str!("../catalog/org.neo.Disk.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-settings",
            id: "org.neo.Settings",
            name: "Settings",
            former: "Neo Settings",
            glyph: icons::SETTINGS,
            top: Color::hex(0x9AA3B2),
            bottom: Color::hex(0x5C6576),
            ink: Color::WHITE,
            background: false,
        },
        "https://github.com/neo-desk/settings",
        include_str!("../catalog/org.neo.Settings.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-launcher",
            id: "org.neo.Launcher",
            name: "Launcher",
            former: "Neo Launcher",
            glyph: icons::SEARCH,
            top: Color::hex(0x5B78E6),
            bottom: Color::hex(0x2B3A8C),
            ink: Color::WHITE,
            background: true,
        },
        "https://github.com/neo-desk/launcher",
        include_str!("../catalog/org.neo.Launcher.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-shell",
            id: "org.neo.Shell",
            name: "NeoShell",
            former: "NeoShell",
            glyph: icons::PANEL_TOP,
            top: Color::hex(0x4A5568),
            bottom: Color::hex(0x1F2733),
            ink: Color::WHITE,
            background: true,
        },
        "https://github.com/neo-desk/shell",
        include_str!("../catalog/org.neo.Shell.desktop"),
    ),
    listing(
        AppInfo {
            bin: "neo-installer",
            id: "org.neo.Installer",
            name: "NeoToolbox",
            former: "Installer",
            glyph: icons::PACKAGE,
            top: Color::hex(0x6FC3DF),
            bottom: Color::hex(0x2B6F9E),
            ink: Color::WHITE,
            background: false,
        },
        "https://github.com/neo-desk/installer",
        include_str!("../catalog/org.neo.Installer.desktop"),
    ),
    // Flows of apps' commands and events, built in an editor; its runtime
    // comes with it.
    listing_with(
        &["neo-flow"],
        AppInfo {
            bin: "neo-flow-editor",
            id: "org.neo.Flow",
            name: "Neo Flow",
            former: "Neo Flow",
            glyph: icons::WORKFLOW,
            top: Color::hex(0x5FD3B8),
            bottom: Color::hex(0x1F7A6B),
            ink: Color::WHITE,
            background: false,
        },
        "https://github.com/neo-desk/flow",
        include_str!("../catalog/org.neo.Flow.desktop"),
    ),
    // The bar along the top of Neo's own desktop, which is Linux's.
    listing_on(
        &["linux"],
        AppInfo {
            bin: "neo-bar",
            id: "org.neo.Bar",
            name: "NeoBar",
            former: "NeoBar",
            glyph: icons::LAYOUT_PANEL_TOP,
            top: Color::hex(0x8A9BB5),
            bottom: Color::hex(0x3B4A66),
            ink: Color::WHITE,
            background: true,
        },
        "https://github.com/neo-desk/bar",
        include_str!("../catalog/org.neo.Bar.desktop"),
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listing_is_whole_and_found_by_its_names() {
        let mut bins: Vec<_> = ALL.iter().map(|l| l.app.bin).collect();
        bins.sort();
        bins.dedup();
        assert_eq!(bins.len(), ALL.len(), "no app twice");
        for l in ALL {
            assert!(l.entry.contains(&format!("Exec={}", l.app.bin)) || l.entry.contains(&format!("Exec={} ", l.app.bin)), "{}'s entry starts it", l.app.bin);
            assert!(l.entry.contains(&format!("Icon={}", l.app.id)), "{}'s entry names its icon", l.app.bin);
            assert!(l.repo.starts_with("https://github.com/neo-desk/"));
            assert!(!l.about().is_empty(), "{} says what it does", l.app.bin);
            assert_eq!(find(l.short()).map(|f| f.app.bin), Some(l.app.bin));
            assert_eq!(find(l.app.bin).map(|f| f.app.bin), Some(l.app.bin));
            assert_eq!(find(&l.app.name.to_uppercase()).map(|f| f.app.bin), Some(l.app.bin));
        }
        assert!(find("nothing").is_none());
    }

    #[test]
    fn neo_flow_is_listed_with_its_runtime() {
        let flow = find("flow-editor").expect("Neo Flow is listed");
        assert_eq!((flow.app.bin, flow.app.id, flow.repo, flow.helpers), ("neo-flow-editor", "org.neo.Flow", "https://github.com/neo-desk/flow", &["neo-flow"][..]));
        assert_eq!(find("Neo Flow").map(|l| l.app.bin), Some("neo-flow-editor"));
        assert!(flow.runs_on("windows-x86_64") && flow.runs_on("macos-aarch64"));
        assert!(ALL.iter().filter(|l| l.app.bin != "neo-flow-editor").all(|l| l.helpers.is_empty()));
        // Found on Windows, where sockets are not listed: the editor's, and the runtime's.
        assert!(neo_desktop::control::ipc::KNOWN.contains(&flow.short()) && neo_desktop::control::ipc::KNOWN.contains(&"flow"));
    }

    #[test]
    fn neobar_is_listed_on_linux_only() {
        let bar = find("bar").expect("NeoBar is listed");
        assert_eq!((bar.app.bin, bar.app.id, bar.repo), ("neo-bar", "org.neo.Bar", "https://github.com/neo-desk/bar"));
        assert!(bar.runs_on("linux-x86_64") && bar.runs_on("linux-aarch64"));
        assert!(!bar.runs_on("macos-aarch64") && !bar.runs_on("windows-x86_64"));
        assert!(find("files").unwrap().runs_on("macos-aarch64"), "the others run everywhere");
        assert_eq!(here().any(|l| l.app.bin == "neo-bar"), cfg!(target_os = "linux"));
        assert_eq!(here().count(), ALL.len() - usize::from(!cfg!(target_os = "linux")));
    }
}
