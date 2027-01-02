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

/// The newest release of the app on `channel`. It may not have this
/// computer's program yet: see [`built_here`].
pub fn latest(listing: &Listing, channel: Channel) -> Result<Release, String> {
    update::latest_in(listing.repo, channel)
}

/// Whether `release` has the app's program for this computer. A release
/// goes out with the programs that have been built, and the Mac one can
/// follow later, when one of GitHub's Macs is free.
pub fn built_here(listing: &Listing, release: &Release) -> bool {
    release.asset(listing.app.bin, &update::platform()).is_some()
}

/// Whether `release` is newer than what is installed and has this
/// computer's program, so that the app should be updated to it. An app
/// whose build is not known is offered it.
pub fn is_update(listing: &Listing, installed: &Installed, release: &Release, chosen: Channel) -> bool {
    built_here(listing, release)
        && match &installed.record {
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
    // What comes with it, beside it, where the release has it for this computer.
    for helper in listing.helpers {
        if release.asset(helper, &update::platform()).is_some() {
            update::install_from(listing.repo, release, helper, &program.with_file_name(format!("{helper}{}", std::env::consts::EXE_SUFFIX)))?;
        }
    }
    update::note_installed(listing.app.bin, &release.commit);
    if here.is_none() {
        add_to_launcher(listing, &program, &release.version)?;
    }
    Ok(Record::load(listing.app.bin).unwrap_or_else(|| Record::of_release(release, &program)))
}

/// Whether the copy of the app that is running is an older build than the
/// one installed, so that it starts on the new one when restarted: an
/// update was put in place under it.
pub fn restart_due(listing: &Listing, installed: &Installed) -> bool {
    due(Record::running(listing.app.bin).as_ref(), installed.record.as_ref())
}

fn due(running: Option<&Record>, installed: Option<&Record>) -> bool {
    matches!((running, installed), (Some(r), Some(i)) if (r.version.as_str(), r.commit.as_str()) != (i.version.as_str(), i.commit.as_str()))
}

/// What a restart of the running app that was asked for waits for, if it
/// does, as a clause read after "restarts once": "your changes are saved".
/// NeoCap 0.1.5 says only "the recording".
pub fn restart_waiting(listing: &Listing) -> Option<String> {
    update::waiting(listing.app.bin)
}

/// What restarting the running app warns of, if it does: a sentence or two
/// to show before Restart is pressed a second time, as NeoTerm on Windows
/// says that it can't always tell whether a command is running.
pub fn restart_warning(listing: &Listing) -> Option<String> {
    update::warning(listing.app.bin)
}

/// Asks the running app to start again on the version installed: it does
/// at once, or once what it would lose is not, such as a recording.
pub fn restart(listing: &Listing) -> Result<(), String> {
    neo_desktop::control::ipc::ask(listing.short(), &serde_json::json!({ "run": format!("{}.updates.restart", listing.short()), "args": [] })).map(|_| ())
}

#[cfg(test)]
mod restart_tests {
    use super::*;

    fn rec(version: &str, commit: &str) -> Record {
        Record { channel: Some(neo_desktop::update::Channel::Stable), version: version.into(), commit: commit.into(), date: String::new(), program: PathBuf::from("/x") }
    }

    #[test]
    fn a_restart_is_due_when_the_running_build_is_not_the_installed_one() {
        assert!(due(Some(&rec("0.1.4", "aaa")), Some(&rec("0.1.5", "bbb"))));
        assert!(!due(Some(&rec("0.1.5", "bbb")), Some(&rec("0.1.5", "bbb"))), "running what is installed");
        assert!(!due(None, Some(&rec("0.1.5", "bbb"))), "an app too old to say what it runs");
        assert!(!due(Some(&rec("0.1.4", "aaa")), None), "nothing known of what is installed");
    }
}

/// Takes the app off this computer and puts `channel`'s release back, as
/// if for the first time: every copy goes, from a release or built from
/// source, under any of its names, and so do its settings and data when
/// `with_data`. The release is fetched and checked before anything is
/// removed, so a failed download leaves the app as it was.
pub fn reinstall(listing: &Listing, with_data: bool) -> Result<Record, String> {
    let here = installed(listing);
    let channel = channel(listing, here.as_ref());
    let release = latest(listing, channel)?;
    if !built_here(listing, &release) {
        return Err(format!("{} {} is not built for {} yet", listing.app.name, release.label(), update::platform()));
    }
    let program = program_path(&listing.app);
    let staging = std::env::temp_dir().join(format!("neo-reinstall-{}-{}", listing.app.bin, std::process::id()));
    let staged = staging.join(program.file_name().ok_or("the program has no name")?);
    let result = (|| {
        update::install_from(listing.repo, &release, listing.app.bin, &staged)?;
        crate::uninstall::uninstall(listing, with_data)?;
        add_to_launcher(listing, &staged, &release.version)?;
        let record = Record::of_release(&release, &program);
        record.save(listing.app.bin);
        update::note_installed(listing.app.bin, &release.commit);
        // The channel is in the settings that went: kept, as it was chosen.
        if with_data && channel != Channel::default() {
            set_channel(listing, channel)?;
        }
        Ok(record)
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Gives a newly installed app its place in the app launcher: its menu
/// entry and icon on Linux, its bundle on macOS, its Start menu shortcut
/// on Windows.
fn add_to_launcher(listing: &Listing, program: &std::path::Path, version: &str) -> Result<(), String> {
    let icons = std::env::temp_dir().join(format!("neo-icons-{}-{}", listing.app.bin, std::process::id()));
    let result = crate::icons::render_one(&listing.app, &icons).and_then(|()| crate::platform::place(&listing.app, program, listing.entry, &icons, version));
    let _ = std::fs::remove_dir_all(&icons);
    crate::platform::refresh();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use neo_desktop::update::Asset;

    use crate::catalog;

    fn release(version: &str, platforms: &[&str]) -> Release {
        let assets = platforms
            .iter()
            .map(|p| Asset { app: "neo-files".into(), name: "Files".into(), platform: (*p).into(), file: format!("neo-files-{p}"), sha256: "00".into(), size: 1 })
            .collect();
        Release { channel: Channel::Stable, version: version.into(), commit: version.into(), date: "2026-12-24T03:17:00Z".into(), assets }
    }

    #[test]
    fn a_release_not_built_for_this_computer_yet_is_no_update() {
        let files = catalog::find("files").unwrap();
        let old = release("0.1.0", &[&update::platform()]);
        let installed = Installed { program: PathBuf::from("/bin/neo-files"), record: Some(Record::of_release(&old, Path::new("/bin/neo-files"))) };
        let built = release("0.2.0", &[&update::platform()]);
        let elsewhere = release("0.2.0", &["elsewhere"]);
        assert!(built_here(files, &built) && is_update(files, &installed, &built, Channel::Stable));
        assert!(!built_here(files, &elsewhere) && !is_update(files, &installed, &elsewhere, Channel::Stable));
        let unknown = Installed { program: PathBuf::from("/bin/neo-files"), record: None };
        assert!(is_update(files, &unknown, &built, Channel::Stable) && !is_update(files, &unknown, &elsewhere, Channel::Stable));
    }
}
