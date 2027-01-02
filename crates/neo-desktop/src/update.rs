//! Keeping an app up to date from Neo's releases.
//!
//! Neo is released on two channels. **Stable** is a release of its own,
//! made from a version tag; **nightly** is built from the main branch
//! each night that it has changed. Each release carries a
//! `manifest.toml` that says what it is (its channel, version, commit and
//! the time it was built) and lists one compressed program for each app
//! on each platform, with its SHA-256.
//!
//! Every app follows a channel of its own, stable unless its settings say
//! otherwise (`channel` under `[updates]` in `apps/<app>.toml`). When the
//! app starts it looks at the newest release on its channel, and if that
//! is newer than itself it fetches its own program from it, checks it,
//! and puts it in place of the installed one, to be run from the next time
//! the app opens; NeoShell says so. While it runs it looks again every few
//! hours, and says when there is something new, to be installed when it
//! next starts. With `auto = false` it only says so, and installing is a
//! button in its settings.
//!
//! A program that was not built for a channel (`cargo build` or `cargo
//! run`) never updates itself: `cargo xtask install` and the release
//! builds say which channel a build is for, and which version of the app,
//! through `NEO_CHANNEL`, `NEO_VERSION`,
//! `NEO_COMMIT` and `NEO_BUILD_DATE` when it is compiled, and
//! `NEO_REPOSITORY` names the GitHub repository it is released from. `NEO_UPDATES=off`
//! in the environment turns updating off, and `NEO_UPDATE_URL` fetches
//! releases from `<url>/<channel>/` instead of GitHub, for trying it out.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::File;
use crate::notify::Notification;

/// Which releases an app follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Released versions: tested, and made now and then.
    #[default]
    Stable,
    /// Built from the main branch every night it changes.
    Nightly,
}

impl Channel {
    pub const ALL: [Channel; 2] = [Channel::Stable, Channel::Nightly];

    /// As it is written in the settings files and the release manifests.
    pub fn key(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Nightly => "nightly",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Channel::Stable => "Stable",
            Channel::Nightly => "Nightly",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Channel::Stable),
            "nightly" => Some(Channel::Nightly),
            _ => None,
        }
    }
}

/// What this program was built as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Build {
    /// The channel it was built for. None for a build of one's own, which
    /// is never replaced.
    pub channel: Option<Channel>,
    pub version: &'static str,
    /// The commit it was built from, in full.
    pub commit: &'static str,
    /// When it was built, as `2026-12-16T03:12:00Z`.
    pub date: &'static str,
}

impl Build {
    /// This program.
    pub fn current() -> Self {
        Self {
            channel: option_env!("NEO_CHANNEL").and_then(Channel::parse),
            // The app's own version, which `cargo xtask` stamps: this crate's
            // is the toolkit's, which an app's release does not follow.
            version: option_env!("NEO_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
            commit: option_env!("NEO_COMMIT").unwrap_or(""),
            date: option_env!("NEO_BUILD_DATE").unwrap_or(""),
        }
    }

    /// Said for the user: `0.2.0`, or `nightly of 16 Dec 2026 (1a2b3c4)`.
    pub fn label(&self) -> String {
        label(self.channel, self.version, self.commit, self.date)
    }
}

fn label(channel: Option<Channel>, version: &str, commit: &str, date: &str) -> String {
    let short = &commit[..commit.len().min(7)];
    match channel {
        Some(Channel::Nightly) => {
            let day = date.get(..10).unwrap_or(date);
            if short.is_empty() { format!("nightly of {day}") } else { format!("nightly of {day} ({short})") }
        }
        _ => version.to_owned(),
    }
}

/// One app's program for one platform, in a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// The program's name, `neo-files`.
    pub app: String,
    /// The app's name as it is shown, `Files`.
    pub name: String,
    /// `linux-x86_64`, `macos-aarch64`, `windows-x86_64`: see [`platform`].
    pub platform: String,
    /// The file in the release: the program itself. Releases before
    /// 0.1.1 gzipped it, as `<file>.gz`, and those are still read.
    pub file: String,
    /// SHA-256 of that file, in hex.
    pub sha256: String,
    pub size: u64,
}

/// A release, as its `manifest.toml` describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub channel: Channel,
    pub version: String,
    pub commit: String,
    pub date: String,
    pub assets: Vec<Asset>,
}

impl Release {
    /// Reads a release manifest.
    pub fn parse(text: &str) -> Result<Self, String> {
        let file = File::parse(text);
        if let Some(problem) = file.problem() {
            return Err(problem);
        }
        let field = |f: &File, key: &str| f.text(&[key]).map(str::to_owned).ok_or_else(|| format!("the release manifest has no {key}"));
        let channel = Channel::parse(&field(&file, "channel")?).ok_or("the release manifest names a channel Neo does not know")?;
        let assets = file
            .each(&["assets"])
            .iter()
            .map(|a| {
                Ok(Asset {
                    app: field(a, "app")?,
                    name: a.text(&["name"]).map(str::to_owned).unwrap_or_else(|| a.text(&["app"]).unwrap_or_default().to_owned()),
                    platform: field(a, "platform")?,
                    file: field(a, "file")?,
                    sha256: field(a, "sha256")?.to_ascii_lowercase(),
                    size: a.number(&["size"]).unwrap_or(0.0) as u64,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self { channel, version: field(&file, "version")?, commit: field(&file, "commit")?, date: field(&file, "date")?, assets })
    }

    /// Said for the user, as [`Build::label`].
    pub fn label(&self) -> String {
        label(Some(self.channel), &self.version, &self.commit, &self.date)
    }

    /// This app's program for this platform, if the release has one.
    pub fn asset(&self, app: &str, platform: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.app == app && a.platform == platform)
    }

    /// Whether the user, following `chosen`, should have this release in
    /// place of `build`. A build from another channel is replaced by
    /// whatever is on the chosen one, so that changing channel takes effect;
    /// on the same channel, a stable release has to be a later version and
    /// a nightly a later night.
    pub fn is_newer_than(&self, build: &Build, chosen: Channel) -> bool {
        self.newer(build.channel, build.version, build.commit, build.date, chosen)
    }

    fn newer(&self, channel: Option<Channel>, version: &str, commit: &str, date: &str, chosen: Channel) -> bool {
        if self.channel != chosen || self.commit == commit {
            return false;
        }
        if channel != Some(chosen) {
            return true;
        }
        match chosen {
            Channel::Stable => version_key(&self.version) > version_key(version),
            // Written as RFC 3339 in UTC, the dates sort as text.
            Channel::Nightly => self.date.as_str() > date,
        }
    }
}

/// `1.2.3` as numbers to compare, ignoring anything after a `-` or `+`.
fn version_key(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("").split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

/// This computer's kind, as releases name it: `linux-x86_64`,
/// `macos-aarch64`, `windows-x86_64`.
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// The GitHub repository this program is released from: the one its build
/// names, else the toolkit's.
pub fn own_repository() -> &'static str {
    option_env!("NEO_REPOSITORY").unwrap_or(env!("CARGO_PKG_REPOSITORY"))
}

/// Where a channel's releases of this app are published, ending in `/`.
pub fn release_url(channel: Channel) -> String {
    release_url_in(own_repository(), channel)
}

/// Where a channel's releases from the repository at `repo` (such as
/// `https://github.com/neo-desk/files`) are published, ending in `/`.
///
/// `NEO_UPDATE_URL` stands in for GitHub: `<url>/<channel>/`, or, where the
/// URL has `{repo}` in it, that replaced by the repository's name, so that
/// several apps' releases can be tried out side by side.
pub fn release_url_in(repo: &str, channel: Channel) -> String {
    url(std::env::var("NEO_UPDATE_URL").ok(), repo, channel)
}

fn url(stand_in: Option<String>, repo: &str, channel: Channel) -> String {
    let repo = repo.trim_end_matches('/');
    if let Some(base) = stand_in.filter(|b| !b.is_empty()) {
        let name = repo.rsplit('/').next().unwrap_or(repo);
        return format!("{}/{}/", base.replace("{repo}", name).trim_end_matches('/'), channel.key());
    }
    match channel {
        // The newest release that is not a pre-release: nightlies are.
        Channel::Stable => format!("{repo}/releases/latest/download/"),
        Channel::Nightly => format!("{repo}/releases/download/nightly/"),
    }
}

/// Fetches `url` into `to` with `curl`, which every system Neo runs on has.
fn fetch(url: &str, to: &Path) -> Result<(), String> {
    let out = crate::command(crate::fs::tool("curl"))
        .args(["--location", "--fail", "--silent", "--show-error", "--connect-timeout", "15", "--max-time", "900", "--output"])
        .arg(to)
        .arg(url)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("curl could not be run: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let said = String::from_utf8_lossy(&out.stderr);
        Err(format!("could not fetch {url}: {}", said.trim().trim_start_matches("curl: ")))
    }
}

/// Where notes of what updating has done are kept.
fn state_dir() -> PathBuf {
    crate::config_dir().join("updates")
}

/// The newest release of this app on `channel`.
pub fn latest(channel: Channel) -> Result<Release, String> {
    latest_in(own_repository(), channel)
}

/// The newest release on `channel` from the repository at `repo`.
pub fn latest_in(repo: &str, channel: Channel) -> Result<Release, String> {
    let to = std::env::temp_dir().join(format!("neo-{}-{}-{:?}.manifest.toml", channel.key(), std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
    let fetched = fetch(&format!("{}manifest.toml", release_url_in(repo, channel)), &to);
    let text = std::fs::read_to_string(&to);
    let _ = std::fs::remove_file(&to);
    // GitHub says 404 until the channel has had a release.
    // A folder that NEO_UPDATE_URL names, likewise, until it has one.
    fetched.map_err(|e| if e.contains(" 404") || e.contains("(37)") { format!("there is no {} release yet", channel.key()) } else { e })?;
    let release = Release::parse(&text.map_err(|e| e.to_string())?)?;
    if release.channel != channel {
        return Err(format!("the {} channel's manifest is for {}", channel.key(), release.channel.key()));
    }
    Ok(release)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Puts `release`'s program for `app` in place of the program at `exe`,
/// having checked that it is what the release says it is. The program
/// already running goes on running; the new one is run from the next
/// time the app opens.
pub fn install(release: &Release, app: &str, exe: &Path) -> Result<(), String> {
    put(own_repository(), release, app, exe, &state_dir())
}

/// [`install`], for a release from the repository at `repo`: what the Neo
/// Installer does for every app. What was put in place is noted, as
/// [`Record`], for the Installer to read.
pub fn install_from(repo: &str, release: &Release, app: &str, exe: &Path) -> Result<(), String> {
    put(repo, release, app, exe, &state_dir())
}

/// The program in a release's `file`: the file itself, or, for releases
/// before 0.1.1, the file gunzipped.
fn program_from(file: &str, packed: Vec<u8>) -> Result<Vec<u8>, String> {
    if !file.ends_with(".gz") {
        return Ok(packed);
    }
    let mut program = Vec::new();
    flate2::read::GzDecoder::new(&packed[..]).read_to_end(&mut program).map_err(|e| format!("{file} could not be unpacked: {e}"))?;
    Ok(program)
}

/// Puts the program in place and notes it in `state`.
fn put(repo: &str, release: &Release, app: &str, exe: &Path, state: &Path) -> Result<(), String> {
    let asset = release.asset(app, &platform()).ok_or_else(|| format!("this release has no {app} for {}", platform()))?;
    let dir = exe.parent().ok_or("the program is in no folder")?;
    // An app installed for the first time has no folder yet.
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    let name = exe.file_name().ok_or("the program has no name")?.to_string_lossy().into_owned();
    // Beside the program, so that it is moved into place, never half copied.
    let download = dir.join(format!(".{name}.download"));
    let fresh = dir.join(format!(".{name}.new"));
    let result = (|| {
        fetch(&format!("{}{}", release_url_in(repo, release.channel), asset.file), &download)?;
        let packed = std::fs::read(&download).map_err(|e| e.to_string())?;
        if asset.size != 0 && packed.len() as u64 != asset.size {
            return Err(format!("{} came to {} bytes, not the {} the release lists", asset.file, packed.len(), asset.size));
        }
        if sha256_hex(&packed) != asset.sha256 {
            return Err(format!("{} is not what the release lists: its SHA-256 differs", asset.file));
        }
        let program = program_from(&asset.file, packed)?;
        std::fs::write(&fresh, &program).map_err(|e| format!("could not write {}: {e}", fresh.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
        // Windows will not have a running program written over, but will
        // have it moved aside.
        #[cfg(windows)]
        {
            let old = dir.join(format!("{name}.old"));
            let _ = std::fs::remove_file(&old);
            if exe.exists() {
                std::fs::rename(exe, &old).map_err(|e| format!("could not move {} aside: {e}", exe.display()))?;
            }
        }
        std::fs::rename(&fresh, exe).map_err(|e| format!("could not put the new {app} in place: {e}"))?;
        resign(exe);
        Record::of_release(release, exe).save_in(state, app);
        Ok(())
    })();
    let _ = std::fs::remove_file(&download);
    let _ = std::fs::remove_file(&fresh);
    result
}

/// On macOS an app's bundle is signed as a whole, and a new program in it
/// breaks that seal: it is signed again, as `cargo xtask install` signs it,
/// under the app's ID so that the permissions it was given stay with it.
fn resign(exe: &Path) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(contents) = exe.parent().and_then(Path::parent).filter(|c| c.file_name().is_some_and(|n| n == "Contents")) else { return };
    let Some(bundle) = contents.parent() else { return };
    let plist = std::fs::read_to_string(contents.join("Info.plist")).unwrap_or_default();
    let Some(id) = plist.split("<key>CFBundleIdentifier</key>").nth(1).and_then(|s| s.split("<string>").nth(1)).and_then(|s| s.split("</string>").next()) else { return };
    let requirement = format!("=designated => identifier \"{id}\"");
    let _ = crate::command("codesign").args(["--force", "--deep", "--sign", "-", "--identifier", id, "-r", &requirement]).arg(bundle).output();
}

// ---------------------------------------------------------------------------
// What is installed, for the Neo Installer

/// A note of which build of an app is installed and where, kept in
/// `updates/<app>.build` in Neo's settings folder. The app writes it when
/// it starts (so a build of one's own, or one from `cargo xtask install`,
/// is known too), and every install writes it, whoever does it: the app's
/// own updater, the Neo Installer or `cargo xtask install --from`. The
/// Installer reads it to show each app's version without running it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The channel it was built for; None for a build of one's own.
    pub channel: Option<Channel>,
    pub version: String,
    pub commit: String,
    pub date: String,
    /// Where its program is.
    pub program: PathBuf,
}

impl Record {
    /// The build that is running now, at `program`.
    pub fn of_build(build: &Build, program: &Path) -> Self {
        Self { channel: build.channel, version: build.version.into(), commit: build.commit.into(), date: build.date.into(), program: program.to_owned() }
    }

    /// A release's build of an app, put in place at `program`.
    pub fn of_release(release: &Release, program: &Path) -> Self {
        Self { channel: Some(release.channel), version: release.version.clone(), commit: release.commit.clone(), date: release.date.clone(), program: program.to_owned() }
    }

    /// Said for the user, as [`Build::label`]: `0.2.0`, `nightly of
    /// 2026-12-16 (1a2b3c4)`, or `0.2.0, built here` for one's own.
    pub fn label(&self) -> String {
        match self.channel {
            None => format!("{}, built here", self.version),
            channel => label(channel, &self.version, &self.commit, &self.date),
        }
    }

    /// Whether `release` is what the user, following `chosen`, should have
    /// in place of this, as [`Release::is_newer_than`] says for a running app.
    /// A build of one's own is never replaced unasked: it reads as newer.
    pub fn is_behind(&self, release: &Release, chosen: Channel) -> bool {
        self.channel.is_some() && release.newer(self.channel, &self.version, &self.commit, &self.date, chosen)
    }

    pub fn encode(&self) -> String {
        let mut file = File::parse("");
        file.set(&["channel"], self.channel.map_or("none", Channel::key));
        file.set(&["version"], self.version.as_str());
        file.set(&["commit"], self.commit.as_str());
        file.set(&["date"], self.date.as_str());
        file.set(&["program"], self.program.to_string_lossy().as_ref());
        file.encode()
    }

    pub fn parse(text: &str) -> Option<Self> {
        let file = File::parse(text);
        let field = |key: &str| file.text(&[key]).map(str::to_owned);
        Some(Self { channel: field("channel").and_then(|c| Channel::parse(&c)), version: field("version")?, commit: field("commit").unwrap_or_default(), date: field("date").unwrap_or_default(), program: PathBuf::from(field("program")?) })
    }

    /// The note for `app` (its program's name, `neo-files`), if there is one.
    pub fn load(app: &str) -> Option<Self> {
        Self::load_from(&state_dir(), app)
    }

    pub fn load_from(state: &Path, app: &str) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(state.join(format!("{app}.build"))).ok()?)
    }

    pub fn save(&self, app: &str) {
        self.save_in(&state_dir(), app);
    }

    pub fn save_in(&self, state: &Path, app: &str) {
        write_whole(state, &format!("{app}.build"), &self.encode());
    }

    /// The build the running copy of `app` is, as it noted when it started:
    /// older than what is installed once an update was put in place under it.
    pub fn running(app: &str) -> Option<Self> {
        Self::running_in(&state_dir(), app)
    }

    pub fn running_in(state: &Path, app: &str) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(state.join(format!("{app}.running"))).ok()?)
    }

    pub fn save_running_in(&self, state: &Path, app: &str) {
        write_whole(state, &format!("{app}.running"), &self.encode());
    }
}

/// Writes `name` in `state` beside and moves it into place, so a reader
/// never sees half of it.
fn write_whole(state: &Path, name: &str, text: &str) {
    let _ = std::fs::create_dir_all(state);
    let to = state.join(name);
    let tmp = state.join(format!(".{name}.{}", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &to).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Why a restart of the running `app` that was asked for waits, if it does:
/// what holds it, such as "the recording".
pub fn waiting(app: &str) -> Option<String> {
    waiting_in(&state_dir(), app)
}

pub fn waiting_in(state: &Path, app: &str) -> Option<String> {
    std::fs::read_to_string(state.join(format!("{app}.waiting"))).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// What restarting the running `app` warns of, if it does: what a Restart
/// button says before it is pressed a second time.
pub fn warning(app: &str) -> Option<String> {
    warning_in(&state_dir(), app)
}

pub fn warning_in(state: &Path, app: &str) -> Option<String> {
    std::fs::read_to_string(state.join(format!("{app}.warning"))).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn note_warning_in(state: &Path, app: &str, warning: Option<&str>) {
    match warning {
        Some(warning) => write_whole(state, &format!("{app}.warning"), warning),
        None => {
            let _ = std::fs::remove_file(state.join(format!("{app}.warning")));
        }
    }
}

fn note_waiting_in(state: &Path, app: &str, why: Option<&str>) {
    match why {
        Some(why) => write_whole(state, &format!("{app}.waiting"), why),
        None => {
            let _ = std::fs::remove_file(state.join(format!("{app}.waiting")));
        }
    }
}

/// Where the running program was moved to while it ran, if it was: on
/// macOS, its bundle renamed under it. The system goes on naming the path
/// it was started from, which no longer is.
static MOVED: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Says that the running program is now at `exe`, as when its bundle was
/// renamed while it ran, so that what updating notes, installs and starts
/// again is there and not at the path it was started from.
pub fn program_moved_to(exe: &Path) {
    *MOVED.lock().unwrap_or_else(|e| e.into_inner()) = Some(exe.to_owned());
}

/// The running program: where it was moved to, else where the system says.
fn own_exe() -> std::io::Result<PathBuf> {
    match MOVED.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        Some(exe) => Ok(exe),
        None => std::env::current_exe(),
    }
}

/// Notes the build that is running, as [`Record`] says, once when the app
/// starts. Not done for a program run from Cargo's build folder (`cargo
/// run`, a test), which is not an installed app: Cargo marks that folder
/// with a `CACHEDIR.TAG`.
fn record_running(app: &str) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| record_running_now(app));
}

fn record_running_now(app: &str) {
    let Ok(exe) = own_exe() else { return };
    let exe = exe.canonicalize().unwrap_or(exe);
    if exe.ancestors().any(|d| d.join("CACHEDIR.TAG").is_file()) {
        return;
    }
    let ours = Record::of_build(&Build::current(), &exe);
    // What is running, for the Installer to tell when it is older than
    // what is installed; and no restart waits in this new copy.
    ours.save_running_in(&state_dir(), app);
    note_waiting_in(&state_dir(), app, None);
    note_warning_in(&state_dir(), app, None);
    // An update put in place while this was running has already noted
    // itself; this program is the old one only if it is not at that path.
    if Record::load(app).is_some_and(|r| r == ours) {
        return;
    }
    ours.save(app);
}

// ---------------------------------------------------------------------------
// The app's own updater, run in the background

/// Whether the app may be restarted now. An app holds restarts while
/// restarting would lose something, such as NeoCap while it records; a
/// restart asked for meanwhile waits, and goes ahead once the hold ends.
///
/// An app can also warn of a restart it cannot tell is safe, such as
/// NeoTerm on Windows, which cannot always see a command running: a Restart
/// button then asks to be pressed a second time, and an update does not
/// restart it by itself.
#[derive(Default)]
struct Gate {
    hold: Option<String>,
    waiting: bool,
    warning: Option<String>,
}

impl Gate {
    /// Asks to restart: `None` to go ahead now, or what it waits for.
    fn ask(&mut self) -> Option<String> {
        self.waiting = self.hold.is_some();
        self.hold.clone()
    }

    fn hold(&mut self, why: Option<String>) {
        self.hold = why;
    }

    /// Whether a restart that waited may go ahead now. Not if the app has
    /// since come to warn of restarting, as NeoTerm on Windows does once a
    /// program it waited for has ended and it can't tell what follows: the
    /// restart then stops waiting, for the warning to be said.
    fn due(&mut self) -> Waited {
        if !self.waiting || self.hold.is_some() {
            return Waited::No;
        }
        if self.warning.is_some() {
            self.waiting = false;
            return Waited::Warned;
        }
        Waited::Now
    }

    /// What a restart that was asked for waits for, while it waits.
    fn waiting_for(&self) -> Option<String> {
        self.hold.clone().filter(|_| self.waiting)
    }

    /// Sets the warning, and says whether it changed.
    fn warn(&mut self, warning: Option<String>) -> bool {
        let changed = self.warning != warning;
        self.warning = warning;
        changed
    }

    fn warning(&self) -> Option<String> {
        self.warning.clone()
    }

    /// Whether an update may restart the app with nobody pressing Restart:
    /// not while it warns of a restart. (While it holds restarts, the
    /// restart waits, as one that was pressed does.)
    fn may_restart_unasked(&self) -> bool {
        self.warning.is_none()
    }
}

static GATE: std::sync::Mutex<Gate> = std::sync::Mutex::new(Gate { hold: None, waiting: false, warning: None });

fn gate() -> std::sync::MutexGuard<'static, Gate> {
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Holds restarts while `why` says what has to happen first for nothing to
/// be lost ("the recording is saved", "your changes are saved"), or lets
/// them go ahead again with `None`. It reads after "restarts once". A restart asked
/// for while held, from the app's Restart button, the Installer or
/// restarting after an update, waits and goes ahead when the hold ends.
pub fn hold_restart(why: Option<&str>) {
    gate().hold(why.map(str::to_owned));
}

/// Warns that restarting could lose something the app cannot tell is there,
/// in a sentence or two said beside a Restart button ("On Windows, NeoTerm
/// can't always tell…"), or stops warning with `None`. The app's own Restart
/// button and NeoToolbox's then ask to be pressed again, and an update does
/// not restart the app by itself. Cheap to call on every poll.
pub fn warn_restart(warning: Option<&str>) {
    let changed = gate().warn(warning.map(str::to_owned));
    let app = crate::AppPrefs::app_name();
    // Written again if gone: another copy of the app may have taken it
    // away as it started or stopped warning, or writing it failed.
    if changed || (warning.is_some() && warning_in(&state_dir(), &app).is_none()) {
        note_warning_in(&state_dir(), &app, warning);
    }
}

/// What restarting the app warns of, if it does: see [`warn_restart`].
pub fn restart_warning() -> Option<String> {
    gate().warning()
}

/// Starts the app again on the program now in place, at once, or once what
/// holds restarts is over: then it says what it waits for. A Restart button
/// that warns of the restart ([`restart_warning`]) has done so before this.
pub fn restart_when_free() -> Option<String> {
    let why = gate().ask();
    match why {
        None => restart(),
        Some(why) => {
            note_waiting_in(&state_dir(), &crate::AppPrefs::app_name(), Some(&why));
            Some(why)
        }
    }
}

/// What became of a restart that waited, as of now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waited {
    /// Nothing waits, or it still does.
    No,
    /// What held it is over: restart now.
    Now,
    /// What held it is over, but the app now warns of restarting: it no
    /// longer waits, and its warning is to be shown for a second press.
    Warned,
}

/// Whether a restart that waited may go ahead now; [`Desktop::poll`]
/// then restarts the app.
///
/// [`Desktop::poll`]: crate::Desktop::poll
pub fn restart_due() -> Waited {
    let due = gate().due();
    if due == Waited::Warned {
        note_waiting_in(&state_dir(), &crate::AppPrefs::app_name(), None);
    }
    due
}

/// What a restart that was asked for waits for, while it waits: shown in
/// the app's settings beside the update that is installed.
pub fn waiting_for() -> Option<String> {
    gate().waiting_for()
}

/// Where updating stands, for showing in the app's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// This build does not update itself, and why.
    Off(&'static str),
    /// Not looked yet.
    Idle,
    Checking,
    /// Nothing newer on the channel.
    UpToDate,
    /// Something newer, not installed: installing is the user's to ask for,
    /// or happens the next time the app starts.
    Available(Release),
    Installing(Release),
    /// Installed, and used from the next time the app opens.
    Installed(Release),
    Failed(String),
}

impl Status {
    /// Said for the user, in a line.
    pub fn describe(&self, app: &str) -> String {
        match self {
            Status::Off(why) => (*why).to_owned(),
            Status::Idle => "Not checked yet.".into(),
            Status::Checking => "Checking for updates…".into(),
            Status::UpToDate => format!("Up to date: {}.", Build::current().label()),
            Status::Available(r) => format!("{} is available.", capitalised(&r.label())),
            Status::Installing(r) => format!("Installing {}…", r.label()),
            Status::Installed(r) => format!("{} is installed. Restart {app} to use it.", capitalised(&r.label())),
            Status::Failed(e) => format!("Could not update: {e}."),
        }
    }

    /// As [`Status::describe`], once a restart was asked for and waits for
    /// `why` ("your changes are saved").
    pub fn describe_waiting(&self, app: &str, why: &str) -> String {
        match self {
            Status::Installed(r) => format!("{} is installed. {} restarts once {why}, so that nothing is lost.", capitalised(&r.label()), capitalised(app)),
            _ => self.describe(app),
        }
    }
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// How often a running app looks for something new.
pub const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

struct Updater {
    status: Status,
    channel: Channel,
    /// When it last looked, and whether a look is under way.
    checked: Option<Instant>,
    busy: bool,
    /// The first look is the one at startup, which installs.
    started: bool,
    /// Whether an update found while running is installed and the app
    /// started again on it.
    restart: bool,
}

static UPDATER: Mutex<Updater> = Mutex::new(Updater { status: Status::Idle, channel: Channel::Stable, checked: None, busy: false, started: false, restart: false });

fn updater() -> std::sync::MutexGuard<'static, Updater> {
    UPDATER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Why this program does not update itself, if it does not.
fn off() -> Option<&'static str> {
    if std::env::var("NEO_UPDATES").is_ok_and(|v| matches!(v.trim(), "off" | "0" | "false" | "no")) {
        return Some("Updates are turned off by NEO_UPDATES.");
    }
    if Build::current().channel.is_none() {
        return Some("This is a build of your own, which does not update itself. Install with cargo xtask install to follow a channel.");
    }
    None
}

/// Where updating stands.
pub fn status() -> Status {
    match off() {
        Some(why) => Status::Off(why),
        None => updater().status.clone(),
    }
}

/// What a running app does about updates, called about once a second by
/// [`Desktop::poll`](crate::Desktop::poll): looks when the app starts, when
/// its channel changes, and every [`CHECK_EVERY`] after. Returns true if
/// the status changed since the last call.
pub fn tick(app: &str, channel: Channel, auto: bool, restart: bool) -> bool {
    record_running(app);
    let mut u = updater();
    u.restart = restart;
    let before = u.status.clone();
    if off().is_some() {
        return false;
    }
    let first = !u.started;
    let due = first || u.channel != channel || u.checked.is_none_or(|t| t.elapsed() >= CHECK_EVERY);
    if due && !u.busy {
        if first {
            u.started = true;
            clean_up_after_windows();
        }
        u.channel = channel;
        u.busy = true;
        u.checked = Some(Instant::now());
        u.status = Status::Checking;
        let app = app.to_owned();
        // Installing is for when the app starts, and later looks only say
        // so; unless the app is to start again on an update.
        std::thread::spawn(move || run(&app, channel, (auto && first) || restart, auto, false));
    }
    u.status != before
}

/// Looks now, as Check for Updates does.
pub fn check_now(app: &str, channel: Channel) {
    start(app, channel, false);
}

/// Installs what is available now, as the Install button does.
pub fn install_now(app: &str, channel: Channel) {
    start(app, channel, true);
}

fn start(app: &str, channel: Channel, install: bool) {
    let mut u = updater();
    if u.busy || off().is_some() {
        return;
    }
    u.started = true;
    u.channel = channel;
    u.busy = true;
    u.checked = Some(Instant::now());
    u.status = Status::Checking;
    let app = app.to_owned();
    std::thread::spawn(move || run(&app, channel, install, false, true));
}

fn set(status: Status) {
    updater().status = status;
}

/// Looks at the channel and does what is called for. `asked` is a look
/// the user asked for, which says what it found even if it said so before.
fn run(app: &str, channel: Channel, install_it: bool, auto: bool, asked: bool) {
    let outcome = own_exe().map_err(|e| e.to_string()).and_then(|exe| {
        // Not through a link: the program itself is replaced.
        let exe = exe.canonicalize().unwrap_or(exe);
        let here = Here { build: Build::current(), exe, state: state_dir() };
        here.run(app, channel, install_it, auto, asked, &set)
    });
    let mut u = updater();
    u.busy = false;
    let installed = matches!(outcome, Ok(Status::Installed(_)));
    u.status = outcome.unwrap_or_else(Status::Failed);
    if installed && u.restart {
        drop(u);
        // Not while it warns of the restart: its Restart button is pressed
        // for that, and it is the next to say so.
        if gate().may_restart_unasked() {
            restart_now();
        }
    }
}

/// The program to start again on, and what it was started with.
fn restart_command() -> Option<(PathBuf, Vec<std::ffi::OsString>)> {
    let exe = placed(own_exe().ok()?);
    Some((exe.canonicalize().unwrap_or(exe), std::env::args_os().skip(1).collect()))
}

/// Where the program now in place is. Once the running program's file has
/// been replaced, Linux names it with " (deleted)" on the end; the new
/// program is at the name without it.
fn placed(exe: PathBuf) -> PathBuf {
    match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => PathBuf::from(s),
        None => exe,
    }
}

#[cfg(test)]
mod restart_tests {
    use super::*;

    #[test]
    fn a_program_moved_while_it_runs_is_started_again_from_where_it_is_now() {
        let moved = PathBuf::from("/Applications/NeoToolbox.app/Contents/MacOS/neo-installer");
        program_moved_to(&moved);
        assert_eq!(own_exe().unwrap(), moved);
        assert_eq!(restart_command().unwrap().0, moved, "not the path it was started from");
        *MOVED.lock().unwrap() = None;
        assert_eq!(own_exe().unwrap(), std::env::current_exe().unwrap());
    }

    #[test]
    fn the_new_program_is_started_from_where_the_old_one_was() {
        assert_eq!(placed(PathBuf::from("/home/a/.local/bin/neo-shell (deleted)")), PathBuf::from("/home/a/.local/bin/neo-shell"));
        assert_eq!(placed(PathBuf::from("/home/a/.local/bin/neo-shell")), PathBuf::from("/home/a/.local/bin/neo-shell"));
    }
}

/// Starts the app again on the program that is now in place: in place of
/// this process where the system can, else as a new one, this one ending.
fn restart_now() {
    if let Some(why) = gate().ask() {
        // After what holds it: Desktop::poll restarts it then.
        note_waiting_in(&state_dir(), &crate::AppPrefs::app_name(), Some(&why));
        return;
    }
    let Some((exe, args)) = restart_command() else { return };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let e = std::process::Command::new(&exe).args(&args).exec();
        eprintln!("could not start {} again: {e}", exe.display());
    }
    #[cfg(not(unix))]
    {
        if std::process::Command::new(&exe).args(&args).spawn().is_ok() {
            std::process::exit(0);
        }
    }
}

/// What an update is done to: the build running, where its program is,
/// and where notes of what was done are kept.
struct Here {
    build: Build,
    exe: PathBuf,
    state: PathBuf,
}

impl Here {
    /// `auto` says whether what is found is installed the next time the
    /// app starts, for saying so.
    fn run(&self, app: &str, channel: Channel, install_it: bool, auto: bool, asked: bool, progress: &dyn Fn(Status)) -> Result<Status, String> {
        let release = latest(channel)?;
        if !release.is_newer_than(&self.build, channel) {
            return Ok(Status::UpToDate);
        }
        if self.note(app, "installed").as_deref() == Some(release.commit.as_str()) {
            // Another window of this app, or an earlier run, put it in place.
            return Ok(Status::Installed(release));
        }
        // A release goes out with the programs that have been built, and
        // the Mac one can follow later (`.github/workflows/mac.yml`): until
        // this computer's is there, the build here is the newest it can have.
        let Some(asset) = release.asset(app, &platform()) else { return Ok(Status::UpToDate) };
        let name = asset.name.clone();
        if !install_it {
            if asked || self.note(app, "told").as_deref() != Some(release.commit.as_str()) {
                let when = if auto && !asked { format!("It is installed the next time {name} starts, or from {name}'s settings.") } else { format!("Install it from {name}'s settings.") };
                tell(&format!("An update to {name} is available"), &format!("{} is out on the {} channel. {when}", capitalised(&release.label()), channel.key()));
                self.set_note(app, "told", &release.commit);
            }
            return Ok(Status::Available(release));
        }
        let Some(_lock) = Lock::take(&self.state.join(format!("{app}.lock"))) else { return Ok(Status::Available(release)) };
        progress(Status::Installing(release.clone()));
        put(own_repository(), &release, app, &self.exe, &self.state)?;
        self.set_note(app, "installed", &release.commit);
        tell(&format!("{name} was updated"), &format!("{} from the {} channel is installed, and is used from the next time {name} opens.", capitalised(&release.label()), channel.key()));
        Ok(Status::Installed(release))
    }

    /// A note kept between runs, such as which release the user was told of.
    fn note(&self, app: &str, what: &str) -> Option<String> {
        std::fs::read_to_string(self.state.join(format!("{app}.{what}"))).ok().map(|s| s.trim().to_owned())
    }

    fn set_note(&self, app: &str, what: &str, value: &str) {
        let _ = std::fs::create_dir_all(&self.state);
        let _ = std::fs::write(self.state.join(format!("{app}.{what}")), value);
    }
}

/// Notes that `commit` of `app` was put in place by someone other than the
/// app (the Neo Installer), so that the app, when it next looks, says that
/// it is installed and offers to restart rather than fetching it again.
pub fn note_installed(app: &str, commit: &str) {
    let state = state_dir();
    let _ = std::fs::create_dir_all(&state);
    let _ = std::fs::write(state.join(format!("{app}.installed")), commit);
}

fn tell(title: &str, body: &str) {
    // With NeoShell not running, the app's settings still say so.
    let _ = Notification::new(title, body).send();
}

/// Keeps two copies of one app from installing at once.
struct Lock(PathBuf);

impl Lock {
    fn take(path: &Path) -> Option<Self> {
        let _ = path.parent().map(std::fs::create_dir_all);
        // One left by a copy that died in the middle is not waited on for ever.
        if crate::config::modified(path).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(30 * 60)) {
            let _ = std::fs::remove_file(path);
        }
        std::fs::OpenOptions::new().write(true).create_new(true).open(path).ok().map(|_| Self(path.to_owned()))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// On Windows the program an update replaced is left beside it, as it was
/// running: gone by the next start.
fn clean_up_after_windows() {
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
        && let Some(name) = exe.file_name()
    {
        let _ = std::fs::remove_file(exe.with_file_name(format!("{}.old", name.to_string_lossy())));
    }
}

/// Starts this app again, as the new program, and ends this one.
pub fn restart() -> ! {
    // From where the program is now: once Linux has seen it replaced, the
    // running one is named as deleted.
    if let Some((exe, args)) = restart_command() {
        let _ = Command::new(exe).args(args).stdin(Stdio::null()).spawn();
    }
    std::process::exit(0)
}

#[cfg(test)]
mod restart_gate_tests {
    use super::*;

    #[test]
    fn a_restart_waits_while_held_and_goes_ahead_when_the_hold_ends() {
        let mut g = Gate::default();
        assert_eq!(g.ask(), None, "nothing holds it: at once");
        g.hold(Some("the recording".into()));
        assert_eq!(g.waiting_for(), None, "held, but nothing asked to restart");
        assert_eq!(g.ask(), Some("the recording".into()), "held: it waits");
        assert_eq!(g.waiting_for(), Some("the recording".into()));
        assert_eq!(g.due(), Waited::No, "not while held");
        g.hold(Some("the recording".into()));
        assert_eq!(g.due(), Waited::No);
        g.hold(None);
        assert_eq!(g.due(), Waited::Now, "the hold is over: now");
        assert_eq!(g.waiting_for(), None);
        let mut g = Gate::default();
        g.hold(Some("the recording".into()));
        g.hold(None);
        assert_eq!(g.due(), Waited::No, "nothing was asked, so nothing is due");
    }

    #[test]
    fn settings_say_what_a_restart_waits_for() {
        let r = Release { channel: Channel::Stable, version: "0.1.6".into(), commit: "abc".into(), date: String::new(), assets: vec![] };
        let installed = Status::Installed(r.clone());
        let label = capitalised(&r.label());
        assert_eq!(installed.describe_waiting("the app", "your changes are saved"), format!("{label} is installed. The app restarts once your changes are saved, so that nothing is lost."));
        assert_eq!(Status::UpToDate.describe_waiting("the app", "x"), Status::UpToDate.describe("the app"), "only an installed update waits");
    }

    #[test]
    fn the_running_build_and_a_waiting_restart_are_noted_beside_the_record() {
        let dir = std::env::temp_dir().join(format!("neo-running-{}", std::process::id()));
        let r = Record { channel: Some(Channel::Stable), version: "0.1.4".into(), commit: "abc".into(), date: "2026-12-26T00:00:00Z".into(), program: PathBuf::from("/x/neo-recorder") };
        r.save_running_in(&dir, "neo-recorder");
        assert_eq!(Record::running_in(&dir, "neo-recorder"), Some(r.clone()));
        assert_eq!(Record::load_from(&dir, "neo-recorder"), None, "the installed record is apart");
        assert_eq!(waiting_in(&dir, "neo-recorder"), None);
        note_waiting_in(&dir, "neo-recorder", Some("the recording"));
        assert_eq!(waiting_in(&dir, "neo-recorder"), Some("the recording".into()));
        note_waiting_in(&dir, "neo-recorder", None);
        assert_eq!(waiting_in(&dir, "neo-recorder"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_warning_stops_an_automatic_restart_but_not_one_that_was_pressed() {
        let mut g = Gate::default();
        assert!(g.may_restart_unasked(), "nothing to warn of");
        assert!(!g.warn(None), "no change");
        assert!(g.warn(Some("NeoTerm can't tell".into())), "changed");
        assert!(!g.warn(Some("NeoTerm can't tell".into())), "the same again is no change");
        assert_eq!(g.warning(), Some("NeoTerm can't tell".into()));
        assert!(!g.may_restart_unasked(), "an update does not restart it by itself");
        assert_eq!(g.ask(), None, "pressed, and so already warned: at once");
        assert!(g.warn(None));
        assert!(g.may_restart_unasked(), "no longer warned of");
    }

    #[test]
    fn a_restart_that_waited_goes_back_to_asking_if_the_app_then_warns() {
        // NeoTerm on Windows: it waits for a program it sees, then, with
        // that ended, can't tell what follows, and warns instead.
        let mut g = Gate::default();
        g.hold(Some("the command running in the terminal finishes".into()));
        assert!(g.ask().is_some(), "waits");
        g.hold(None);
        g.warn(Some("NeoTerm can't tell".into()));
        assert_eq!(g.due(), Waited::Warned, "not restarted: the warning is said, for a press to restart");
        assert_eq!(g.waiting_for(), None, "no longer waiting");
        assert_eq!(g.due(), Waited::No, "and said once");
    }

    #[test]
    fn a_warning_is_noted_beside_the_record_for_neotoolbox() {
        let dir = std::env::temp_dir().join(format!("neo-warning-{}", std::process::id()));
        assert_eq!(warning_in(&dir, "neo-terminal"), None);
        note_warning_in(&dir, "neo-terminal", Some("Restarting stops it."));
        assert_eq!(warning_in(&dir, "neo-terminal"), Some("Restarting stops it.".into()));
        note_warning_in(&dir, "neo-terminal", None);
        assert_eq!(warning_in(&dir, "neo-terminal"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const MANIFEST: &str = r#"
channel = "nightly"
version = "0.2.0"
commit = "1a2b3c4d5e6f"
date = "2026-12-16T03:12:00Z"

[[assets]]
app = "neo-files"
name = "Files"
platform = "linux-x86_64"
file = "neo-files-linux-x86_64.gz"
sha256 = "ABCDEF"
size = 12

[[assets]]
app = "neo-files"
platform = "macos-aarch64"
file = "neo-files-macos-aarch64.gz"
sha256 = "00"
"#;

    fn build(channel: Option<Channel>, version: &'static str, commit: &'static str, date: &'static str) -> Build {
        Build { channel, version, commit, date }
    }

    #[test]
    fn a_manifest_is_read() {
        let r = Release::parse(MANIFEST).unwrap();
        assert_eq!((r.channel, r.version.as_str(), r.assets.len()), (Channel::Nightly, "0.2.0", 2));
        let a = r.asset("neo-files", "linux-x86_64").unwrap();
        assert_eq!((a.name.as_str(), a.sha256.as_str(), a.size), ("Files", "abcdef", 12));
        assert_eq!(r.asset("neo-files", "macos-aarch64").unwrap().name, "neo-files", "the program's name stands in for a missing one");
        assert!(r.asset("neo-files", "windows-x86_64").is_none() && r.asset("neo-code", "linux-x86_64").is_none());
        assert_eq!(r.label(), "nightly of 2026-12-16 (1a2b3c4)");
        assert!(Release::parse("channel = \"weekly\"\nversion = \"1\"\ncommit = \"a\"\ndate = \"d\"").is_err());
        assert!(Release::parse("channel = \"stable\"").unwrap_err().contains("no version"));
        assert!(Release::parse("channel = = 1").is_err());
    }

    #[test]
    fn what_counts_as_newer() {
        let mut stable = Release::parse(MANIFEST).unwrap();
        stable.channel = Channel::Stable;
        let on = |c, v, d| build(Some(c), v, "0000", d);
        // Stable goes by version.
        assert!(stable.is_newer_than(&on(Channel::Stable, "0.1.9", ""), Channel::Stable));
        assert!(!stable.is_newer_than(&on(Channel::Stable, "0.2.0", ""), Channel::Stable));
        assert!(!stable.is_newer_than(&on(Channel::Stable, "0.10.0", ""), Channel::Stable));
        // Nightly goes by the night.
        let nightly = Release::parse(MANIFEST).unwrap();
        assert!(nightly.is_newer_than(&on(Channel::Nightly, "0.2.0", "2026-12-15T03:00:00Z"), Channel::Nightly));
        assert!(!nightly.is_newer_than(&on(Channel::Nightly, "0.2.0", "2026-12-17T03:00:00Z"), Channel::Nightly));
        // The very build it is, never.
        assert!(!nightly.is_newer_than(&build(Some(Channel::Nightly), "0.2.0", "1a2b3c4d5e6f", "2020"), Channel::Nightly));
        // Changing channel takes whatever is on the new one, older or not.
        assert!(stable.is_newer_than(&on(Channel::Nightly, "0.3.0", "2027"), Channel::Stable));
        assert!(nightly.is_newer_than(&on(Channel::Stable, "0.9.0", "2027"), Channel::Nightly));
        // A release from a channel other than the one followed, never.
        assert!(!nightly.is_newer_than(&on(Channel::Stable, "0.1.0", ""), Channel::Stable));
        assert_eq!((version_key("v1.2.3-rc.1"), version_key("1.10")), (vec![1, 2, 3], vec![1, 10]));
    }

    #[test]
    fn a_record_says_what_is_installed_and_whether_it_is_behind() {
        let stable = |v: &str, c: &str| Release { channel: Channel::Stable, version: v.into(), commit: c.into(), date: "2026-12-20T03:00:00Z".into(), assets: vec![] };
        let r = Record::of_release(&stable("0.2.0", "aaa"), Path::new("/x/neo-files"));
        assert_eq!(Record::parse(&r.encode()), Some(r.clone()), "written and read back");
        assert_eq!(r.label(), "0.2.0");
        assert!(r.is_behind(&stable("0.2.1", "bbb"), Channel::Stable));
        assert!(!r.is_behind(&stable("0.2.0", "aaa"), Channel::Stable));
        let mut nightly = stable("0.3.0", "ccc");
        nightly.channel = Channel::Nightly;
        assert!(r.is_behind(&nightly, Channel::Nightly), "a stable build moves to nightly when that is chosen");
        let own = Record { channel: None, ..r.clone() };
        assert_eq!(own.label(), "0.2.0, built here");
        assert!(!own.is_behind(&stable("9.0.0", "zzz"), Channel::Stable), "a build of one's own is never replaced unasked");
        assert_eq!(Record::parse(&own.encode()).map(|o| o.channel), Some(None));
        assert_eq!(Record::parse("version = \"1\""), None, "a note with no program says nothing");
        let dir = std::env::temp_dir().join(format!("neo-record-{}", std::process::id()));
        r.save_in(&dir, "neo-files");
        assert_eq!(Record::load_from(&dir, "neo-files"), Some(r));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing left beside it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_release_carries_plain_programs_and_older_ones_gzipped_programs_still_install() {
        let program = b"\x7fELF the program".to_vec();
        assert_eq!(program_from("neo-files-linux-x86_64", program.clone()), Ok(program.clone()));
        assert_eq!(program_from("neo-files-windows-x86_64.exe", program.clone()), Ok(program.clone()));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&program).unwrap();
        assert_eq!(program_from("neo-files-linux-x86_64.gz", gz.finish().unwrap()), Ok(program.clone()));
        assert!(program_from("neo-files-linux-x86_64.gz", program).is_err(), "a file that says it is gzipped and is not is refused");
    }

    #[test]
    fn several_repositories_can_stand_in_side_by_side() {
        assert_eq!(url(None, "https://github.com/neo-desk/files/", Channel::Stable), "https://github.com/neo-desk/files/releases/latest/download/");
        assert_eq!(url(None, "https://github.com/neo-desk/code", Channel::Nightly), "https://github.com/neo-desk/code/releases/download/nightly/");
        assert_eq!(url(Some("file:///tmp/r/{repo}/".into()), "https://github.com/neo-desk/code", Channel::Nightly), "file:///tmp/r/code/nightly/");
        assert_eq!(url(Some("file:///tmp/r".into()), "https://github.com/neo-desk/code", Channel::Stable), "file:///tmp/r/stable/", "one folder for every app, as before");
    }

    #[test]
    fn channels_are_written_and_read() {
        for c in Channel::ALL {
            assert_eq!(Channel::parse(c.key()), Some(c));
        }
        assert_eq!((Channel::parse(" Nightly "), Channel::parse("beta"), Channel::default()), (Some(Channel::Nightly), None, Channel::Stable));
        assert_eq!(label(Some(Channel::Stable), "0.3.1", "abc", "2026"), "0.3.1");
    }

    /// Publishes a release of one app, `neo-demo`, in `dir/nightly`, as
    /// the release workflow does.
    fn publish(dir: &Path, commit: &str, date: &str, program: &[u8]) -> Release {
        let releases = dir.join("nightly");
        std::fs::create_dir_all(&releases).unwrap();
        let packed = program.to_vec();
        let file = format!("neo-demo-{}{}", platform(), std::env::consts::EXE_SUFFIX);
        std::fs::write(releases.join(&file), &packed).unwrap();
        let manifest = format!(
            "channel = \"nightly\"\nversion = \"0.2.0\"\ncommit = \"{commit}\"\ndate = \"{date}\"\n\n[[assets]]\napp = \"neo-demo\"\nname = \"Demo\"\nplatform = \"{}\"\nfile = \"{file}\"\nsha256 = \"{}\"\nsize = {}\n",
            platform(),
            sha256_hex(&packed),
            packed.len()
        );
        std::fs::write(releases.join("manifest.toml"), &manifest).unwrap();
        Release::parse(&manifest).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn an_app_is_told_of_updates_and_installs_them_checked() {
        let dir = std::env::temp_dir().join(format!("neo-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let release = publish(&dir.join("releases"), "abc", "2026-12-16T03:12:00Z", b"#!/bin/sh\necho new\n");
        // SAFETY: the only test here that reads or sets the variable.
        unsafe { std::env::set_var("NEO_UPDATE_URL", format!("file://{}", dir.join("releases").display())) };
        let exe = dir.join("bin").join("neo-demo");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"old").unwrap();
        let here = Here { build: build(Some(Channel::Nightly), "0.2.0", "old", "2026-12-15T03:00:00Z"), exe: exe.clone(), state: dir.join("state") };
        let steps = std::cell::RefCell::new(vec![]);
        let progress = |s: Status| steps.borrow_mut().push(s);

        // Looked at while running: told, once, and nothing is changed.
        assert_eq!(here.run("neo-demo", Channel::Nightly, false, true, false, &progress), Ok(Status::Available(release.clone())));
        assert_eq!(here.note("neo-demo", "told").as_deref(), Some("abc"));
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        // On stable, there is nothing there: a channel with no release is a failure, said.
        assert_eq!(here.run("neo-demo", Channel::Stable, false, true, false, &progress).unwrap_err(), "there is no stable release yet");

        // At startup it is installed, and noted, so another window does not do it again.
        assert_eq!(here.run("neo-demo", Channel::Nightly, true, true, false, &progress), Ok(Status::Installed(release.clone())));
        assert_eq!(std::fs::read(&exe).unwrap(), b"#!/bin/sh\necho new\n");
        assert_eq!(steps.borrow().as_slice(), [Status::Installing(release.clone())]);
        assert_eq!(std::fs::read_dir(exe.parent().unwrap()).unwrap().count(), 1, "nothing is left beside it");
        assert!(!dir.join("state/neo-demo.lock").exists());
        std::fs::write(&exe, b"old").unwrap();
        assert_eq!(here.run("neo-demo", Channel::Nightly, true, true, false, &progress), Ok(Status::Installed(release.clone())));
        assert_eq!(std::fs::read(&exe).unwrap(), b"old", "already installed");

        // The build that is running is that release: up to date.
        let current = Here { build: build(Some(Channel::Nightly), "0.2.0", "abc", "2026-12-16T03:12:00Z"), ..here };
        assert_eq!(current.run("neo-demo", Channel::Nightly, true, true, false, &progress), Ok(Status::UpToDate));

        // A newer release that has no program for this computer yet (its Mac
        // build comes later) leaves the build here as it is, with no error.
        let manifest = dir.join("releases/nightly/manifest.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, text.replace("commit = \"abc\"", "commit = \"def\"").replace(&format!("platform = \"{}\"", platform()), "platform = \"elsewhere\"")).unwrap();
        assert_eq!(current.run("neo-demo", Channel::Nightly, true, true, false, &progress), Ok(Status::UpToDate));
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        std::fs::write(&manifest, text).unwrap();

        // One that is not what the release lists is not put in place.
        let mut tampered = release.clone();
        tampered.assets[0].sha256 = "00".repeat(32);
        assert!(install(&tampered, "neo-demo", &exe).unwrap_err().contains("SHA-256"));
        assert!(install(&release, "neo-other", &exe).unwrap_err().contains("no neo-other"));
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        unsafe { std::env::remove_var("NEO_UPDATE_URL") };
        std::fs::remove_dir_all(dir).unwrap();
    }
}
