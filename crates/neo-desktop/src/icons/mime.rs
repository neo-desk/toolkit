//! What kind of file a file is, as the freedesktop.org shared MIME-info
//! database says by its name, and which icons from the icon theme show
//! that kind: the names Nautilus and Dolphin look up for a file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// One line of a `globs2` file: `weight:type:pattern[:flags]`.
#[derive(Clone, Debug, PartialEq)]
struct Glob {
    weight: u32,
    mime: String,
    pattern: String,
    case_sensitive: bool,
}

/// The database's files that say which names are which kind, and which
/// icon a kind has.
#[derive(Debug, Default)]
pub(crate) struct Database {
    globs: Vec<Glob>,
    /// `icons`: the icon a kind names for itself.
    icons: HashMap<String, String>,
    /// `generic-icons`: the broader icon a kind falls back to.
    generic: HashMap<String, String>,
}

/// The folders the database is in, most wanted first.
fn dirs() -> Vec<PathBuf> {
    let home = crate::fs::home_dir();
    let data_home = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::iter::once(data_home).chain(data_dirs.split(':').map(PathBuf::from)).map(|d| d.join("mime")).collect()
}

fn pairs(text: &str) -> impl Iterator<Item = (String, String)> + '_ {
    text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once(':')).map(|(a, b)| (a.trim().to_owned(), b.trim().to_owned()))
}

impl Database {
    /// The database as the system has it, read once.
    pub(crate) fn system() -> &'static Database {
        static DB: OnceLock<Database> = OnceLock::new();
        DB.get_or_init(|| Database::read(&dirs()))
    }

    fn read(dirs: &[PathBuf]) -> Database {
        let mut db = Database::default();
        // Later folders are wanted less: what an earlier one says stands.
        for dir in dirs {
            if let Ok(text) = std::fs::read_to_string(dir.join("globs2")) {
                db.add_globs(&text);
            }
            for (file, map) in [("icons", &mut db.icons), ("generic-icons", &mut db.generic)] {
                if let Ok(text) = std::fs::read_to_string(dir.join(file)) {
                    for (mime, icon) in pairs(&text) {
                        map.entry(mime).or_insert(icon);
                    }
                }
            }
        }
        db
    }

    fn add_globs(&mut self, text: &str) {
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let mut parts = line.splitn(4, ':');
            let (Some(weight), Some(mime), Some(pattern)) = (parts.next(), parts.next(), parts.next()) else { continue };
            let Ok(weight) = weight.parse() else { continue };
            let case_sensitive = parts.next().is_some_and(|flags| flags.split(',').any(|f| f == "cs"));
            if mime.is_empty() || pattern.is_empty() || mime == "__NOGLOBS__" {
                continue;
            }
            self.globs.push(Glob { weight, mime: mime.to_owned(), pattern: pattern.to_owned(), case_sensitive });
        }
    }

    /// The kind a file named `name` is, by the heaviest pattern it
    /// matches, then the longest.
    pub(crate) fn of_name(&self, name: &str) -> Option<&str> {
        let folded = name.to_lowercase();
        self.globs
            .iter()
            .filter(|g| if g.case_sensitive { matches(&g.pattern, name) } else { matches(&g.pattern.to_lowercase(), &folded) })
            .max_by(|a, b| a.weight.cmp(&b.weight).then(a.pattern.len().cmp(&b.pattern.len())).then(std::cmp::Ordering::Greater))
            .map(|g| g.mime.as_str())
    }

    /// The icon names that show `mime`, the most particular first.
    pub(crate) fn icon_names(&self, mime: &str) -> Vec<String> {
        let mut out = vec![];
        out.extend(self.icons.get(mime).cloned());
        out.push(mime.replace('/', "-"));
        out.extend(self.generic.get(mime).cloned());
        if let Some((media, _)) = mime.split_once('/') {
            out.push(format!("{media}-x-generic"));
        }
        out.dedup();
        out
    }
}

/// Whether `name` matches a glob of `*`, `?` and plain characters. One
/// with a `[` set is not tried: few kinds need one.
fn matches(pattern: &str, name: &str) -> bool {
    if pattern.contains('[') {
        return false;
    }
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    // The usual backtracking match, remembering the last star.
    let (mut pi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// The `Icon=` a desktop entry names.
fn desktop_entry_icon(path: &Path) -> Option<String> {
    use std::io::Read;
    // A desktop entry is small: one that is not is read no further.
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(64 << 10).read_to_string(&mut text).ok()?;
    let mut in_entry = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        } else if in_entry && let Some(icon) = line.strip_prefix("Icon=") {
            return Some(icon.trim().to_owned()).filter(|i| !i.is_empty());
        }
    }
    None
}

/// The icon names for the file at `path`, the most particular first: a
/// standard folder's own, a desktop entry's, its kind's, and last a
/// plain file's.
pub(crate) fn icon_names(db: &Database, path: &Path, is_dir: bool) -> Vec<String> {
    if is_dir {
        let home = crate::fs::home_dir();
        let mut out = vec![];
        if path == home {
            out.push("user-home".to_owned());
        } else {
            let standard = [("DESKTOP", "user-desktop"), ("DOCUMENTS", "folder-documents"), ("DOWNLOAD", "folder-download"), ("MUSIC", "folder-music"), ("PICTURES", "folder-pictures"), ("VIDEOS", "folder-videos"), ("TEMPLATES", "folder-templates"), ("PUBLICSHARE", "folder-publicshare")];
            out.extend(standard.iter().filter(|(key, _)| crate::fs::user_dir(key) == path).map(|(_, icon)| (*icon).to_owned()));
        }
        out.push("folder".to_owned());
        return out;
    }
    let mut out = vec![];
    if crate::fs::has_extension(path, &["desktop"]) {
        out.extend(desktop_entry_icon(path));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match db.of_name(&name) {
        Some(mime) => out.extend(db.icon_names(mime)),
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) {
                    out.push("application-x-executable".to_owned());
                }
            }
        }
    }
    out.extend(["text-x-generic", "unknown"].map(str::to_owned));
    out.dedup();
    out
}

/// The kind the file at `path` is, by its name.
pub(crate) fn of(path: &Path) -> Option<&'static str> {
    Database::system().of_name(&path.file_name()?.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLOBS2: &str = "# comment\n50:application/pdf:*.pdf\n50:text/x-c++src:*.C:cs\n50:text/x-csrc:*.c\n10:text/x-readme:README*\n55:application/x-compressed-tar:*.tar.gz\n50:application/gzip:*.gz\n50:text/x-makefile:Makefile\n";

    fn db() -> Database {
        let mut db = Database::default();
        db.add_globs(GLOBS2);
        db.icons.insert("application/pdf".into(), "x-office-document-pdf".into());
        db.generic.insert("application/pdf".into(), "x-office-document".into());
        db
    }

    #[test]
    fn a_name_is_the_kind_its_heaviest_then_longest_pattern_says() {
        let db = db();
        assert_eq!(db.of_name("Report.PDF"), Some("application/pdf"), "case folded");
        assert_eq!(db.of_name("main.C"), Some("text/x-c++src"), "case kept where the pattern says");
        assert_eq!(db.of_name("main.c"), Some("text/x-csrc"));
        assert_eq!(db.of_name("site.tar.gz"), Some("application/x-compressed-tar"), "heavier wins");
        assert_eq!(db.of_name("notes.gz"), Some("application/gzip"));
        assert_eq!(db.of_name("README.md"), Some("text/x-readme"));
        assert_eq!(db.of_name("Makefile"), Some("text/x-makefile"));
        assert_eq!(db.of_name("ChatGPT Installer.exe"), None);
    }

    #[test]
    fn globs_match_stars_and_question_marks() {
        assert!(matches("*.pdf", "a.pdf"));
        assert!(matches("a?c*", "abcdef"));
        assert!(!matches("*.pdf", "a.pdfx"));
        assert!(!matches("*.[1-9]", "a.1"), "sets are not tried");
    }

    #[test]
    fn a_kind_is_shown_by_its_own_icon_then_its_dashed_name_then_broader_ones() {
        assert_eq!(db().icon_names("application/pdf"), ["x-office-document-pdf", "application-pdf", "x-office-document", "application-x-generic"]);
        assert_eq!(db().icon_names("text/x-csrc"), ["text-x-csrc", "text-x-generic"]);
    }

    #[test]
    fn folders_desktop_entries_and_unknown_files_have_names_too() {
        let db = db();
        let root = std::env::temp_dir().join(format!("neo-mime-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(icon_names(&db, &root, true), ["folder"]);
        assert_eq!(icon_names(&db, &crate::fs::home_dir(), true), ["user-home", "folder"]);
        let entry = root.join("app.desktop");
        std::fs::write(&entry, "[Desktop Action x]\nIcon=wrong\n[Desktop Entry]\nName=App\nIcon=org.example.App\n").unwrap();
        assert_eq!(icon_names(&db, &entry, false)[0], "org.example.App");
        let plain = root.join("thing.unknownkind");
        std::fs::write(&plain, "x").unwrap();
        assert_eq!(icon_names(&db, &plain, false), ["text-x-generic", "unknown"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(icon_names(&db, &plain, false)[0], "application-x-executable");
        }
        assert_eq!(icon_names(&db, &root.join("gone.pdf"), false)[0], "x-office-document-pdf", "by name, even if it has gone");
        std::fs::remove_dir_all(root).unwrap();
    }
}
