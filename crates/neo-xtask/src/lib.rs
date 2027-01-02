//! Project tasks for Neo apps: installing them into this computer's app
//! launcher, drawing their icons, and building and packing them for a
//! release. A repository of Neo apps has a small `xtask` program that says
//! which apps it has and hands them to [`main`]:
//!
//! ```ignore
//! fn main() -> std::process::ExitCode {
//!     neo_xtask::main(neo_xtask::Project { root, apps: APPS, repository: env!("CARGO_PKG_REPOSITORY") })
//! }
//! ```
//!
//! ```sh
//! cargo xtask install      # build the apps and add them to this computer's app launcher
//! cargo xtask install --from nightly   # or install them from a release instead
//! cargo xtask uninstall    # remove them again
//! cargo xtask icons        # redraw dist/icons
//! cargo xtask package --channel nightly --out DIR    # build and pack the apps for a release
//! cargo xtask manifest --channel nightly --out DIR   # list every platform's packs in DIR's manifest.toml
//! ```
//!
//! An installed app updates itself from the channel it was built for:
//! `install` builds for stable unless told `--channel nightly`, or
//! `--channel none` for a build that leaves itself alone. See
//! `neo_desktop::update`.
//!
//! Where things go:
//!
//! - macOS: `~/Applications/Files.app` and so on, which Launchpad,
//!   Spotlight and the Dock pick up.
//! - Linux: binaries in `~/.local/bin`, menu entries in
//!   `~/.local/share/applications` and icons in `~/.local/share/icons`.
//!   Set `PREFIX` to install elsewhere, such as `/usr/local`.
//! - Windows: `%LOCALAPPDATA%\Programs\Neo`, with shortcuts in the
//!   Start menu's Neo folder.

mod app_info;
pub mod catalog;
mod deps;
mod icons;
pub mod launcher;
pub mod rename;
pub mod settings;
pub mod uninstall;
mod platform;
mod release;

use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::sync::OnceLock;

pub use app_info::AppInfo;
use neo_desktop::update::{self, Channel};

/// A repository of Neo apps.
pub struct Project {
    /// The workspace's root, with `dist/applications` and `dist/icons` in it.
    pub root: PathBuf,
    pub apps: &'static [AppInfo],
    /// The repository on GitHub the apps are released from, whose releases
    /// they update themselves from.
    pub repository: &'static str,
}

static PROJECT: OnceLock<Project> = OnceLock::new();
/// Programs released beside the apps, with no menu entry of their own.
static HELPERS: OnceLock<&'static [&'static str]> = OnceLock::new();

/// The programs this repository releases and installs beside its apps,
/// with no menu entry of their own: Neo Flow's runtime, `neo-flow`.
pub fn helpers() -> &'static [&'static str] {
    HELPERS.get().copied().unwrap_or(&[])
}

fn project() -> &'static Project {
    PROJECT.get().expect("neo_xtask::main sets the project first")
}

pub fn root() -> PathBuf {
    project().root.clone()
}

/// The apps this repository installs.
pub fn apps() -> &'static [AppInfo] {
    project().apps
}

/// The version of the apps this repository releases, from its Cargo.toml:
/// `[workspace.package]`, else `[package]`.
pub fn version() -> String {
    std::fs::read_to_string(root().join("Cargo.toml")).ok().and_then(|t| version_in(&t)).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
}

fn version_in(toml: &str) -> Option<String> {
    let in_table = |name: &str| {
        let mut inside = false;
        toml.lines().find_map(|line| {
            let line = line.trim();
            if line.starts_with('[') {
                inside = line == name;
                return None;
            }
            let (key, value) = line.split_once('=')?;
            (inside && key.trim() == "version").then(|| value.trim().trim_matches('"').to_owned()).filter(|v| !v.is_empty() && !v.starts_with('{'))
        })
    };
    in_table("[workspace.package]").or_else(|| in_table("[package]"))
}

pub fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| root().join("target"))
}

/// Where the programs to install are, when not the ones built here.
static PROGRAMS: OnceLock<PathBuf> = OnceLock::new();

/// The release the programs to install were fetched from, if they were.
static FETCHED: OnceLock<update::Release> = OnceLock::new();
/// What the programs built here were stamped with, if anything.
static STAMPED: OnceLock<release::Stamp> = OnceLock::new();

fn installed_from() -> Option<&'static update::Release> {
    FETCHED.get()
}

fn stamped() -> Option<&'static release::Stamp> {
    STAMPED.get()
}

/// Path of a release binary, with `.exe` on Windows.
pub fn built(bin: &str) -> PathBuf {
    PROGRAMS.get().cloned().unwrap_or_else(|| target_dir().join("release")).join(format!("{bin}{}", std::env::consts::EXE_SUFFIX))
}

/// Builds every app, stamped with the channel it is to update from, if any.
fn build(stamp: Option<&release::Stamp>) -> Result<(), String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.arg("build").arg("--release").current_dir(root());
    // Each app says its own version, not the toolkit's.
    cmd.env("NEO_VERSION", version());
    for app in apps() {
        cmd.args(["-p", app.bin]);
    }
    // A helper is a package of its own, in the workspace or a dependency.
    for helper in helpers() {
        cmd.args(["-p", helper]);
    }
    match stamp {
        Some(stamp) => {
            println!("building for the {} channel", stamp.channel.key());
            stamp.apply(&mut cmd);
        }
        // A build of one's own: nothing left over from the environment says otherwise.
        None => {
            cmd.env_remove("NEO_CHANNEL");
        }
    }
    let status = cmd.status().map_err(|e| format!("could not run cargo: {e}"))?;
    if status.success() { Ok(()) } else { Err("the build failed".into()) }
}

fn usage() -> ExitCode {
    eprintln!("usage: cargo xtask <install [--no-build] [--no-deps] [--channel stable|nightly|none] [--from stable|nightly] | deps [--install] | uninstall | icons | package --channel C --out DIR [--no-build] | manifest --channel C --out DIR>");
    ExitCode::from(2)
}

/// The value after `--name`, if it is there.
fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// The channel named after `--name`: `Ok(None)` for `none`.
fn channel_option(args: &[String], name: &str, default: Option<Channel>) -> Result<Option<Channel>, String> {
    match option(args, name) {
        None => Ok(default),
        Some("none") => Ok(None),
        Some(c) => Channel::parse(c).map(Some).ok_or_else(|| format!("{name} is stable, nightly or none, not {c}")),
    }
}

/// Does the task the command line asks for, for `project`'s apps.
/// [`main`], for a repository whose release carries `helpers` beside its
/// apps: programs built from packages of those names, released, fetched
/// and installed next to the first app, with no menu entry of their own.
pub fn main_with_helpers(project: Project, helpers: &'static [&'static str]) -> ExitCode {
    let _ = HELPERS.set(helpers);
    main(project)
}

pub fn main(project: Project) -> ExitCode {
    let _ = PROJECT.set(project);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("install") => {
            let skip_build = args.iter().any(|a| a == "--no-build");
            // What Neo needs from outside itself comes first, unless told
            // not to: an install without it is an install that half works.
            let deps = if args.iter().any(|a| a == "--no-deps") { deps::ensure(false) } else { deps::ensure(true) };
            let programs = match channel_option(&args, "--from", None) {
                // From a release: nothing is built here.
                Ok(Some(channel)) => deps.and_then(|()| release::fetch(channel)).map(|(dir, from)| {
                    let _ = PROGRAMS.set(dir);
                    let _ = FETCHED.set(from);
                }),
                Ok(None) if skip_build => deps,
                Ok(None) => deps.and_then(|()| channel_option(&args, "--channel", Some(Channel::Stable))).and_then(|c| {
                    let stamp = c.map(release::Stamp::new);
                    build(stamp.as_ref())?;
                    if let Some(stamp) = stamp {
                        let _ = STAMPED.set(stamp);
                    }
                    Ok(())
                }),
                Err(e) => Err(e),
            };
            programs.and_then(|()| platform::install())
        }
        Some("package") => (|| {
            let channel = channel_option(&args, "--channel", None)?.ok_or("package needs --channel stable or nightly")?;
            let out = PathBuf::from(option(&args, "--out").ok_or("package needs --out DIR")?);
            if !args.iter().any(|a| a == "--no-build") {
                build(Some(&release::Stamp::new(channel)))?;
            }
            release::package(&out)
        })(),
        Some("manifest") => (|| {
            let channel = channel_option(&args, "--channel", None)?.ok_or("manifest needs --channel stable or nightly")?;
            let out = PathBuf::from(option(&args, "--out").ok_or("manifest needs --out DIR")?);
            release::manifest(&out, &release::Stamp::new(channel))
        })(),
        Some("deps") => deps::ensure(args.iter().any(|a| a == "--install")),
        Some("uninstall") => platform::uninstall(),
        Some("icons") => icons::render_all(&root().join("dist/icons")),
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod version_tests {
    #[test]
    fn version_in_reads_the_workspace_package_then_the_package() {
        let ws = "[workspace]\nmembers = [\"xtask\"]\n\n[workspace.package]\nversion = \"0.1.4\"\nedition = \"2024\"\n";
        assert_eq!(super::version_in(ws).as_deref(), Some("0.1.4"));
        let one = "[package]\nname = \"x\"\nversion = \"2.0.1\"\n[dependencies]\nversion = \"9\"\n";
        assert_eq!(super::version_in(one).as_deref(), Some("2.0.1"));
        assert_eq!(super::version_in("[package]\nversion.workspace = true\n[workspace.package]\nversion = \"0.3.0\"\n").as_deref(), Some("0.3.0"));
        assert_eq!(super::version_in("[dependencies]\nserde = \"1\"\n"), None);
    }
}
