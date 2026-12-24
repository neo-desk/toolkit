//! Any Neo app, installed and updated from its releases on this computer:
//! what the Neo Installer and `neo install` / `neo update` do.
//!
//! An app is found where `cargo xtask install` puts it (see the crate's
//! docs), or where [`Record`] says its program is. Installing an app that
//! is not here yet also puts it in the app launcher, as `cargo xtask
//! install` does, with its menu entry from the [catalog](crate::catalog)
//! and its icon drawn on the spot; updating one only replaces its program.

use std::path::PathBuf;

use neo_desktop::config::{self, File};
use neo_desktop::update::{self, Channel, Record, Release};

use crate::catalog::Listing;
pub use crate::platform::program_path;

/// An app that is on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub program: PathBuf,
    /// Which build it is, if that is known: it is, once the app has run
    /// with a toolkit that notes it, or was installed by one.
    pub record: Option<Record>,
}

/// The app, if it is on this computer.
pub fn installed(listing: &Listing) -> Option<Installed> {
    let record = Record::load(listing.app.bin).filter(|r| r.program.exists());
    if let Some(r) = record {
        return Some(Installed { program: r.program.clone(), record: Some(r) });
    }
    let program = program_path(&listing.app);
    program.exists().then_some(Installed { program, record: None })
}

/// The channel the app follows: its own setting (`channel` under
/// `[updates]` in `apps/<app>.toml`), else the one its build was made for,
/// else stable, as the app itself decides.
pub fn channel(listing: &Listing, installed: Option<&Installed>) -> Channel {
    let file = File::app(listing.app.bin);
    file.text(&["updates", "channel"]).and_then(Channel::parse).or_else(|| installed.and_then(|i| i.record.as_ref()).and_then(|r| r.channel)).unwrap_or_default()
}

/// Has the app follow `channel` from now on. The app reads its settings
/// again while it runs, so it follows at once.
pub fn set_channel(listing: &Listing, channel: Channel) -> Result<(), String> {
    let mut file = File::open(config::app_path(listing.app.bin));
    file.set(&["updates", "channel"], channel.key());
    file.save().map_err(|e| format!("could not save {}'s settings: {e}", listing.app.name))
}

/// The newest release of the app on `channel`.
pub fn latest(listing: &Listing, channel: Channel) -> Result<Release, String> {
    let release = update::latest_in(listing.repo, channel)?;
    if release.asset(listing.app.bin, &update::platform()).is_none() {
        return Err(format!("the {} release of {} has nothing for {}", channel.key(), listing.app.name, update::platform()));
    }
    Ok(release)
}

/// Whether `release` is newer than what is installed, so that the app
/// should be updated to it. An app whose build is not known is offered it.
pub fn is_update(installed: &Installed, release: &Release, chosen: Channel) -> bool {
    match &installed.record {
        Some(r) => r.is_behind(release, chosen),
        None => true,
    }
}

/// Installs `release` of the app: in place of the program that is here,
/// or, for an app that is not here yet, where `cargo xtask install` puts
/// it, with its entry in the app launcher. A copy of the app that is
/// running goes on running, and uses the new program from when it next
/// opens; it is told, so that its own Restart button shows.
pub fn install(listing: &Listing, release: &Release) -> Result<Record, String> {
    let here = installed(listing);
    let program = here.as_ref().map_or_else(|| program_path(&listing.app), |i| i.program.clone());
    update::install_from(listing.repo, release, listing.app.bin, &program)?;
    update::note_installed(listing.app.bin, &release.commit);
    if here.is_none() {
        add_to_launcher(listing, &program)?;
    }
    Ok(Record::load(listing.app.bin).unwrap_or_else(|| Record::of_release(release, &program)))
}

/// Gives a newly installed app its place in the app launcher: its menu
/// entry and icon on Linux, its bundle on macOS, its Start menu shortcut
/// on Windows.
fn add_to_launcher(listing: &Listing, program: &std::path::Path) -> Result<(), String> {
    let icons = std::env::temp_dir().join(format!("neo-icons-{}-{}", listing.app.bin, std::process::id()));
    let result = crate::icons::render_one(&listing.app, &icons).and_then(|()| crate::platform::place(&listing.app, program, listing.entry, &icons));
    let _ = std::fs::remove_dir_all(&icons);
    crate::platform::refresh();
    result
}
