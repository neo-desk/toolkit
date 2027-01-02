//! Who is asking, over the runtime's socket: the process at the other end
//! (as the system says, not as it claims), its program, and whether it
//! is one the runtime started, or one they started, and so on. A flow's
//! programs and agents can reach the socket like anything else the user
//! runs; they must never answer the runtime's questions or grant a flow
//! more, or a flow would need no person. So only the people's own apps,
//! NeoShell and Neo Flow's editor, not started by the runtime, are given
//! the questions' keys, and only they may answer or grant.
//!
//! Each system: Linux reads `/proc` and makes the runtime the subreaper
//! of what it starts, so that a program that leaves its parent behind is
//! still found to be the runtime's; macOS and Windows ask the system's
//! list of processes (through `sysinfo`), and the runtime keeps the ids of
//! what it started, to know a process whose parent was one of them (on
//! Unix its process group, on Windows the parent the system kept for it).

use std::sync::Mutex;

/// The people's own apps, by their program's name.
pub const PEOPLES_APPS: [&str; 2] = ["neo-shell", "neo-flow-editor"];

/// The process at the other end of a connection.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub pid: u32,
    /// Its program's name, without `.exe`: `neo-shell`.
    pub program: String,
    /// Whether the runtime started it, or something the runtime started did.
    pub from_runtime: bool,
}

impl Peer {
    /// Whether it may be given keys, answer and grant.
    pub fn is_peoples_app(&self) -> bool {
        !self.from_runtime && PEOPLES_APPS.contains(&self.program.as_str())
    }

    /// Who answered, for the run log: the user, and the app the system says
    /// they answered in.
    pub fn by(&self) -> String {
        crate::grants::someone(&format!("{} (process {})", self.program, self.pid))
    }
}

/// The processes the runtime started, newest last.
static STARTED: Mutex<Vec<u32>> = Mutex::new(vec![]);

/// Notes a process the runtime started: a program, Claude Code.
pub fn started(pid: u32) {
    if let Ok(mut s) = STARTED.lock() {
        if s.len() >= 4096 {
            s.drain(..1024);
        }
        s.push(pid);
    }
}

fn was_started(pid: u32) -> bool {
    STARTED.lock().is_ok_and(|s| s.contains(&pid))
}

/// Makes the runtime the parent of last resort of everything it starts,
/// where the system allows it (Linux): a process whose parent ends is
/// then handed to the runtime, not to the system, and stays its own.
pub fn keep_descendants() {
    #[cfg(target_os = "linux")]
    // SAFETY: a flag on this process alone.
    unsafe {
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    }
}

/// The process `pid`, as the system says; none if it can't say.
pub fn of(pid: Option<u32>) -> Option<Peer> {
    let pid = pid?;
    let program = program(pid)?;
    Some(Peer { pid, program, from_runtime: from_runtime(pid) })
}

/// Whether `pid` is a process the runtime started, or one of theirs.
pub fn from_runtime(pid: u32) -> bool {
    let me = std::process::id();
    if pid == me {
        return false;
    }
    #[cfg(unix)]
    {
        // Programs are started in a process group of their own.
        // SAFETY: asks about a process by its id.
        let group = unsafe { libc::getpgid(pid as libc::pid_t) };
        if group > 0 && was_started(group as u32) {
            return true;
        }
    }
    let mut at = pid;
    for _ in 0..256 {
        if was_started(at) {
            return true;
        }
        match parent(at) {
            Some(p) if p == me => return true,
            Some(p) if p != at && p > 0 => at = p,
            // At the top, or the parent is gone (Windows keeps its id,
            // checked above at the next turn).
            Some(p) => return was_started(p),
            None => return false,
        }
    }
    // Deeper than any real tree: take it as a trick.
    true
}

#[cfg(target_os = "linux")]
fn parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // pid (comm) state ppid …: comm may hold spaces and brackets.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "linux")]
fn program(pid: u32) -> Option<String> {
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    Some(exe.file_stem()?.to_string_lossy().trim_end_matches(" (deleted)").to_owned())
}

#[cfg(not(target_os = "linux"))]
fn system(pid: u32) -> Option<(Option<u32>, Option<std::path::PathBuf>)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let p = Pid::from_u32(pid);
    let mut s = System::new().ok()?;
    s.refresh_processes_specifics(ProcessesToUpdate::Some(&[p]), true, ProcessRefreshKind::nothing().with_exe(UpdateKind::Always));
    let proc_ = s.process(p)?;
    Some((proc_.parent().map(|p| p.as_u32()), proc_.exe().map(std::path::Path::to_path_buf)))
}

#[cfg(not(target_os = "linux"))]
fn parent(pid: u32) -> Option<u32> {
    system(pid)?.0
}

#[cfg(not(target_os = "linux"))]
fn program(pid: u32) -> Option<String> {
    Some(system(pid)?.1?.file_stem()?.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn what_the_runtime_started_is_known_as_its_own() {
        // A child of this process, and its child.
        let mut child = std::process::Command::new("sh").args(["-c", "sleep 5 & echo $!; wait"]).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut line).unwrap();
        let grandchild: u32 = line.trim().parse().unwrap();
        assert!(from_runtime(child.id()), "a child");
        assert!(from_runtime(grandchild), "a child's child");
        assert!(!from_runtime(std::process::id()), "the runtime itself");
        let me = of(Some(std::process::id())).unwrap();
        assert!(!me.from_runtime && !me.is_peoples_app(), "a test program is not NeoShell: {me:?}");
        let _ = child.kill();
        let _ = child.wait();
        // Not a child, but in a process group the runtime started.
        let mut grouped = std::process::Command::new("sleep");
        grouped.arg("5");
        std::os::unix::process::CommandExt::process_group(&mut grouped, 0);
        let mut g = grouped.spawn().unwrap();
        started(g.id());
        assert!(from_runtime(g.id()));
        let _ = g.kill();
        let _ = g.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn one_that_leaves_its_parent_is_still_the_runtimes() {
        keep_descendants();
        // sh starts sleep and ends at once: sleep's parent is gone.
        let out = std::process::Command::new("sh").args(["-c", "setsid sleep 5 >/dev/null 2>&1 & echo $!"]).output().unwrap();
        let orphan: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(parent(orphan), Some(std::process::id()), "handed to the runtime, not to the system");
        assert!(from_runtime(orphan));
        // SAFETY: stops the test's own sleep.
        unsafe {
            libc::kill(orphan as i32, libc::SIGKILL);
        }
    }

    #[test]
    fn only_the_peoples_apps_not_the_runtimes_answer() {
        let shell = Peer { pid: 1, program: "neo-shell".into(), from_runtime: false };
        assert!(shell.is_peoples_app());
        assert!(!Peer { from_runtime: true, ..shell.clone() }.is_peoples_app(), "a NeoShell the runtime started is a flow's");
        assert!(!Peer { program: "neo".into(), ..shell.clone() }.is_peoples_app(), "the command line could be run by a flow's program");
        assert!(shell.by().contains("neo-shell (process 1)"));
    }
}
