//! The icon the system shows for a file, as its file manager does: an
//! app's own (a Windows program's, a macOS app's, a Linux desktop entry's),
//! a shortcut's being that of what it opens, and otherwise the icon for its
//! kind of file. Also the thumbnail the system makes of a document, such as
//! a PDF's first page. On Linux, icons come from the icon theme: see
//! [`theme`] and the kinds of file the shared MIME-info database knows.

use std::path::Path;

use neo::Image;

/// What an icon is kept under, so each is read once: the file itself where
/// its icon is its own (a program, a shortcut, an app, a desktop entry, a
/// folder, which may be a standard one with an icon of its own), otherwise
/// its kind, by extension, which every file of that kind shares.
pub fn key(path: &Path, is_dir: bool) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let own: &[&str] = if cfg!(windows) {
        &["exe", "lnk", "ico", "cur", "ani", "url", "dll", "scr", "cpl", "msc", "appref-ms", "website"]
    } else if cfg!(target_os = "macos") {
        &["app", "prefpane", "bundle", "plugin", "appex", "icns", "webloc", "inetloc"]
    } else {
        &["desktop", "appimage"]
    };
    // A file with no extension on Linux may be a program, or anything.
    let untyped = ext.is_empty() && cfg!(unix) && !cfg!(target_os = "macos");
    if is_dir || own.contains(&ext.as_str()) || untyped {
        format!("path:{}", path.display())
    } else {
        format!("type:{ext}")
    }
}

/// The icon of the file at `path`, `side` pixels square, as the system's
/// file manager shows it; `None` where the system has none to give.
pub fn of_file(path: &Path, side: usize) -> Option<Image> {
    let side = side.max(1);
    #[cfg(windows)]
    let pixels = windows::icon(path, side);
    #[cfg(target_os = "macos")]
    let pixels = mac::icon(path, side);
    #[cfg(all(unix, not(target_os = "macos")))]
    let pixels = linux::icon(path, side);
    pixels.map(|rgba| Image::new(side as u32, side as u32, rgba))
}

/// The system's thumbnail of the file at `path`, no larger than `side`
/// pixels either way, where it makes one: on Windows the shell's (PDFs,
/// Office files, videos, anything with a thumbnail handler), on macOS Quick
/// Look's, on Linux the freedesktop.org thumbnail cache's or an installed
/// thumbnailer's. Slow for a file seen the first time: call it off the main
/// thread.
pub fn thumbnail(path: &Path, side: u32) -> Option<Image> {
    let side = side.max(1);
    #[cfg(windows)]
    let made = windows::thumbnail(path, side);
    #[cfg(target_os = "macos")]
    let made = mac::thumbnail(path, side);
    #[cfg(all(unix, not(target_os = "macos")))]
    let made = linux::thumbnail(path, side);
    made.map(|(w, h, rgba)| Image::new(w, h, rgba))
}

#[cfg(all(unix, not(target_os = "macos")))]
pub mod theme;

#[cfg(all(unix, not(target_os = "macos")))]
mod mime;

/// Reads a PNG, or any picture `image` reads, shrunk to fit `side`.
#[cfg(not(windows))]
fn read_picture(path: &Path, side: u32) -> Option<(u32, u32, Vec<u8>)> {
    let picture = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let picture = if picture.width().max(picture.height()) > side { picture.thumbnail(side, side) } else { picture };
    let rgba = picture.into_rgba8();
    Some((rgba.width(), rgba.height(), rgba.into_raw()))
}

/// Runs `command` and says whether it ended well within `patience`; one
/// still going then is stopped.
#[cfg(not(windows))]
fn finished_in_time(command: &mut std::process::Command, patience: std::time::Duration) -> bool {
    use std::process::Stdio;
    let Ok(mut child) = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    let until = std::time::Instant::now() + patience;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// How long a system tool gets to make one thumbnail.
#[cfg(not(windows))]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(6);

/// Premultiplied colour to straight, in place, for RGBA or BGRA pixels.
#[cfg(any(windows, target_os = "macos"))]
fn unpremultiply(pixels: &mut [u8]) {
    for p in pixels.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

/// Icons and thumbnails from the freedesktop.org icon theme, MIME-info
/// database and thumbnail specification.
#[cfg(all(unix, not(target_os = "macos")))]
mod linux {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use super::{mime, theme};

    /// The themes, read again now and then, should the user choose another.
    fn themes() -> theme::Themes {
        static KEPT: Mutex<Option<(Instant, theme::Themes)>> = Mutex::new(None);
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        match &*kept {
            Some((when, themes)) if when.elapsed() < Duration::from_secs(60) => themes.clone(),
            _ => {
                let themes = theme::Themes::current();
                *kept = Some((Instant::now(), themes.clone()));
                themes
            }
        }
    }

    pub fn icon(path: &Path, side: usize) -> Option<Vec<u8>> {
        let names = mime::icon_names(mime::Database::system(), path, path.is_dir());
        let themes = themes();
        names.iter().find_map(|name| themes.find(name, side as u32)).and_then(|file| theme::pixels(&file, side as u32))
    }

    /// `file://` and the path, with what a URI may not hold escaped.
    pub(super) fn uri(path: &Path) -> String {
        use std::os::unix::ffi::OsStrExt;
        let mut out = String::from("file://");
        for &b in path.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"/-_.~!$&'()*+,;=:@".contains(&b) {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    /// The name a thumbnail of `path` has in the cache: the MD5 of its URI.
    pub(super) fn cache_name(path: &Path) -> String {
        use md5::Digest;
        let digest = md5::Md5::digest(uri(path).as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect::<String>() + ".png"
    }

    fn cache_home() -> PathBuf {
        std::env::var_os("XDG_CACHE_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| crate::fs::home_dir().join(".cache"))
    }

    /// Whether a kept thumbnail is there and not older than the file.
    fn fresh(thumb: &Path, changed: std::time::SystemTime) -> bool {
        std::fs::metadata(thumb).and_then(|m| m.modified()).is_ok_and(|t| t >= changed)
    }

    /// Where Neo keeps the thumbnails it makes itself: not in the shared
    /// cache, whose files carry tags other apps check.
    fn own_dir() -> PathBuf {
        cache_home().join("neo/thumbnails")
    }

    pub fn thumbnail(path: &Path, side: u32) -> Option<(u32, u32, Vec<u8>)> {
        let changed = std::fs::metadata(path).ok()?.modified().ok()?;
        let name = cache_name(path);
        // What the desktop's file manager has made already, largest first.
        let shared = cache_home().join("thumbnails");
        for size in ["xx-large", "x-large", "large", "normal"] {
            let kept = shared.join(size).join(&name);
            if fresh(&kept, changed) {
                return super::read_picture(&kept, side);
            }
        }
        let own = own_dir();
        let kept = own.join(&name);
        if fresh(&kept, changed) {
            return super::read_picture(&kept, side);
        }
        let failed = own.join(format!("{name}.none"));
        if fresh(&failed, changed) {
            return None;
        }
        let mime = mime::of(path)?;
        let thumbnailer = thumbnailers().into_iter().find(|t| t.mimes.iter().any(|m| m == mime))?;
        std::fs::create_dir_all(&own).ok()?;
        let work = own.join(format!("making-{}-{name}", std::process::id()));
        let mut command = thumbnailer.command(path, &work, side.max(256))?;
        let made = super::finished_in_time(&mut command, super::PATIENCE) && std::fs::rename(&work, &kept).is_ok();
        let _ = std::fs::remove_file(&work);
        if !made {
            let _ = std::fs::write(&failed, b"");
            return None;
        }
        super::read_picture(&kept, side)
    }

    /// An installed thumbnailer: which kinds it makes pictures of, and how.
    #[derive(Clone, Debug, PartialEq)]
    pub(super) struct Thumbnailer {
        pub mimes: Vec<String>,
        pub exec: Vec<String>,
    }

    impl Thumbnailer {
        pub(super) fn parse(text: &str) -> Option<Thumbnailer> {
            let mut in_entry = false;
            let (mut mimes, mut exec, mut try_exec) = (vec![], None, None);
            for line in text.lines().map(str::trim) {
                if line.starts_with('[') {
                    in_entry = line == "[Thumbnailer Entry]";
                } else if in_entry && let Some((key, value)) = line.split_once('=') {
                    match key.trim() {
                        "MimeType" => mimes = value.split(';').map(str::trim).filter(|m| !m.is_empty()).map(str::to_owned).collect(),
                        "Exec" => exec = Some(split_exec(value.trim())),
                        "TryExec" => try_exec = Some(value.trim().to_owned()),
                        _ => {}
                    }
                }
            }
            let exec = exec.filter(|e| !e.is_empty())?;
            if let Some(program) = try_exec
                && !on_path(&program)
            {
                return None;
            }
            Some(Thumbnailer { mimes, exec })
        }

        /// The command that makes a `size` pixel picture of `input` at `output`.
        pub(super) fn command(&self, input: &Path, output: &Path, size: u32) -> Option<std::process::Command> {
            let fill = |arg: &str| {
                let mut out = String::new();
                let mut chars = arg.chars();
                while let Some(c) = chars.next() {
                    if c != '%' {
                        out.push(c);
                        continue;
                    }
                    match chars.next() {
                        Some('i') => out.push_str(&input.to_string_lossy()),
                        Some('u') => out.push_str(&uri(input)),
                        Some('o') => out.push_str(&output.to_string_lossy()),
                        Some('s') => out.push_str(&size.to_string()),
                        Some('%') => out.push('%'),
                        _ => {}
                    }
                }
                out
            };
            let (program, args) = self.exec.split_first()?;
            let mut c = crate::command(program);
            c.args(args.iter().map(|a| fill(a)));
            Some(c)
        }
    }

    /// An `Exec=` line's words, with double quotes kept together.
    fn split_exec(line: &str) -> Vec<String> {
        let (mut out, mut word, mut quoted, mut any) = (vec![], String::new(), false, false);
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    quoted = !quoted;
                    any = true;
                }
                '\\' if quoted => word.extend(chars.next()),
                c if c.is_whitespace() && !quoted => {
                    if any || !word.is_empty() {
                        out.push(std::mem::take(&mut word));
                    }
                    any = false;
                }
                c => word.push(c),
            }
        }
        if any || !word.is_empty() {
            out.push(word);
        }
        out
    }

    fn on_path(program: &str) -> bool {
        if program.starts_with('/') {
            return Path::new(program).is_file();
        }
        std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
    }

    /// The thumbnailers installed, the user's first.
    fn thumbnailers() -> Vec<Thumbnailer> {
        let home = crate::fs::home_dir();
        let data_home = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
        let data_dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let dirs = std::iter::once(data_home).chain(data_dirs.split(':').map(PathBuf::from));
        let mut out = vec![];
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir.join("thumbnailers")) else { continue };
            let mut files: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "thumbnailer")).collect();
            files.sort();
            out.extend(files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).filter_map(|t| Thumbnailer::parse(&t)));
        }
        out
    }
}

/// Reads icons and thumbnails from AppKit and Quick Look.
#[cfg(target_os = "macos")]
mod mac {
    use std::path::Path;

    use objc2::AllocAnyThread;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext, NSWorkspace};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    /// The icon Finder shows for the file, drawn `side` pixels square.
    pub fn icon(path: &Path, side: usize) -> Option<Vec<u8>> {
        let path = path.to_str()?;
        autoreleasepool(|_| {
            let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path));
            let n = side as isize;
            // SAFETY: a null plane asks AppKit to allocate the pixels itself;
            // the sizes describe 8-bit RGBA rows of `side` pixels.
            let rep = unsafe {
                NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                    NSBitmapImageRep::alloc(),
                    std::ptr::null_mut(),
                    n,
                    n,
                    8,
                    4,
                    true,
                    false,
                    NSDeviceRGBColorSpace,
                    n * 4,
                    32,
                )
            }?;
            let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
            NSGraphicsContext::saveGraphicsState_class();
            NSGraphicsContext::setCurrentContext(Some(&context));
            let all = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(side as f64, side as f64));
            // A zero source rectangle is the whole image, at its best size for `all`.
            image.drawInRect_fromRect_operation_fraction(all, NSRect::ZERO, NSCompositingOperation::Copy, 1.0);
            context.flushGraphics();
            NSGraphicsContext::restoreGraphicsState_class();
            let data = rep.bitmapData();
            let row = rep.bytesPerRow() as usize;
            if data.is_null() || row < side * 4 {
                return None;
            }
            let mut pixels = Vec::with_capacity(side * side * 4);
            for y in 0..side {
                // SAFETY: the rep holds `side` rows of `row` bytes each.
                pixels.extend_from_slice(unsafe { std::slice::from_raw_parts(data.add(y * row), side * 4) });
            }
            // AppKit draws with premultiplied alpha.
            super::unpremultiply(&mut pixels);
            Some(pixels)
        })
    }

    /// Quick Look's thumbnail: `qlmanage` writes `<name>.png` into the
    /// folder it is given.
    pub fn thumbnail(path: &Path, side: u32) -> Option<(u32, u32, Vec<u8>)> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let work = std::env::temp_dir().join(format!("neo-thumb-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).ok()?;
        let mut c = crate::command("qlmanage");
        c.args(["-t", "-s", &side.to_string(), "-o"]).arg(&work).arg(path);
        let made = super::finished_in_time(&mut c, super::PATIENCE);
        let picture = if made { std::fs::read_dir(&work).ok().and_then(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "png"))) } else { None };
        let out = picture.and_then(|p| super::read_picture(&p, side));
        let _ = std::fs::remove_dir_all(&work);
        out
    }
}

/// Reads the icons and thumbnails Windows shows, as the shell gives them.
#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::SIZE;
    use windows_sys::Win32::Graphics::Gdi::{BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits, GetObjectW, HBITMAP, SelectObject};
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows_sys::Win32::UI::Controls::{ILD_TRANSPARENT, ImageList_GetIcon};
    use windows_sys::Win32::UI::Shell::{SHCreateItemFromParsingName, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SYSICONINDEX, SHGetFileInfoW, SHGetImageList, SHIL_EXTRALARGE, SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DI_MASK, DI_NORMAL, DestroyIcon, DrawIconEx, HICON};
    use windows_sys::core::GUID;

    const IID_IIMAGELIST: GUID = GUID { data1: 0x46EB5926, data2: 0x582E, data3: 0x4017, data4: [0x9F, 0xDF, 0xE8, 0x99, 0x8D, 0xAA, 0x09, 0x50] };
    const IID_ISHELLITEMIMAGEFACTORY: GUID = GUID { data1: 0xBCC18B79, data2: 0xBA16, data3: 0x442F, data4: [0x80, 0xC4, 0x8A, 0x59, 0xC3, 0x0C, 0x46, 0x3B] };

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// The icon of the file at `path`, a shortcut's being that of what it
    /// opens, as a `side` × `side` square of straight-alpha RGBA pixels:
    /// the shell's own at that size (as sharp as Explorer's), else the
    /// 48 pixel one from the system's list.
    pub fn icon(path: &Path, side: usize) -> Option<Vec<u8>> {
        let wide = wide(path);
        // SAFETY: the path ends in a nul, every handle made here is checked
        // before use and let go of after, and the pixels read are within the
        // bitmap made to hold them.
        unsafe {
            // The shell wants COM on the thread that asks; more than once does no harm.
            CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
            if let Some((w, h, pixels)) = shell_image(&wide, side as i32, SIIGBF_ICONONLY)
                && w as usize == side
                && h as usize == side
            {
                return Some(pixels);
            }
            let icon = system_icon(&wide)?;
            let pixels = draw(icon, side);
            DestroyIcon(icon);
            pixels
        }
    }

    /// The shell's thumbnail of the file, if it has a thumbnail handler
    /// for it: no icon stands in.
    pub fn thumbnail(path: &Path, side: u32) -> Option<(u32, u32, Vec<u8>)> {
        let wide = wide(path);
        // SAFETY: as for `icon`.
        unsafe {
            CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
            shell_image(&wide, side as i32, SIIGBF_THUMBNAILONLY)
        }
    }

    /// `IShellItemImageFactory::GetImage`, as straight-alpha RGBA.
    unsafe fn shell_image(wide: &[u16], side: i32, flags: i32) -> Option<(u32, u32, Vec<u8>)> {
        unsafe {
            let mut factory: *mut c_void = null_mut();
            if SHCreateItemFromParsingName(wide.as_ptr(), null_mut(), &IID_ISHELLITEMIMAGEFACTORY, &mut factory) < 0 || factory.is_null() {
                return None;
            }
            // Its methods, after IUnknown's three: GetImage(SIZE, SIIGBF, HBITMAP*).
            let table = *(factory as *const *const usize);
            let get_image: unsafe extern "system" fn(*mut c_void, SIZE, i32, *mut HBITMAP) -> i32 = std::mem::transmute(*table.add(3));
            let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*table.add(2));
            let mut bitmap: HBITMAP = null_mut();
            let asked = get_image(factory, SIZE { cx: side, cy: side }, flags, &mut bitmap);
            release(factory);
            if asked < 0 || bitmap.is_null() {
                return None;
            }
            let pixels = read_bitmap(bitmap);
            DeleteObject(bitmap);
            pixels
        }
    }

    /// A bitmap's pixels, top row first, red first and straight alpha.
    unsafe fn read_bitmap(bitmap: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
        unsafe {
            let mut info: BITMAP = std::mem::zeroed();
            if GetObjectW(bitmap, size_of::<BITMAP>() as i32, (&mut info as *mut BITMAP).cast()) == 0 || info.bmWidth <= 0 || info.bmHeight == 0 {
                return None;
            }
            let (w, h) = (info.bmWidth, info.bmHeight.abs());
            let mut header: BITMAPINFO = std::mem::zeroed();
            header.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
            let mut pixels = vec![0u8; w as usize * h as usize * 4];
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let rows = GetDIBits(dc, bitmap, 0, h as u32, pixels.as_mut_ptr().cast(), &mut header, DIB_RGB_COLORS);
            DeleteDC(dc);
            if rows == 0 {
                return None;
            }
            // A thumbnail with no alpha is opaque; one with alpha is premultiplied.
            if pixels.chunks_exact(4).all(|p| p[3] == 0) {
                pixels.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            } else {
                super::unpremultiply(&mut pixels);
            }
            pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
            Some((w as u32, h as u32, pixels))
        }
    }

    /// The icon at its 48 pixel size, from the system's list of them; the
    /// 32 pixel one if that list cannot be had.
    unsafe fn system_icon(wide: &[u16]) -> Option<HICON> {
        unsafe {
            let mut info: SHFILEINFOW = std::mem::zeroed();
            let size = size_of::<SHFILEINFOW>() as u32;
            if SHGetFileInfoW(wide.as_ptr(), 0, &mut info, size, SHGFI_SYSICONINDEX) != 0 {
                let mut list: *mut c_void = null_mut();
                if SHGetImageList(SHIL_EXTRALARGE as i32, &IID_IIMAGELIST, &mut list) >= 0 && !list.is_null() {
                    let icon = ImageList_GetIcon(list as _, info.iIcon, ILD_TRANSPARENT);
                    // The list is a COM object, given with a count taken on it: IUnknown's third method gives it back.
                    let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*(*(list as *const *const usize)).add(2));
                    release(list);
                    if !icon.is_null() {
                        return Some(icon);
                    }
                }
            }
            let mut info: SHFILEINFOW = std::mem::zeroed();
            (SHGetFileInfoW(wide.as_ptr(), 0, &mut info, size, SHGFI_ICON | SHGFI_LARGEICON) != 0 && !info.hIcon.is_null()).then_some(info.hIcon)
        }
    }

    unsafe fn draw(icon: HICON, side: usize) -> Option<Vec<u8>> {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            // A negative height is a bitmap whose first row is its top one.
            info.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: side as i32, biHeight: -(side as i32), biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
            let mut bits: *mut c_void = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            let bytes = std::slice::from_raw_parts_mut(bits.cast::<u8>(), side * side * 4);
            let drawn = DrawIconEx(dc, 0, 0, icon, side as i32, side as i32, 0, null_mut(), DI_NORMAL) != 0;
            let mut pixels = bytes.to_vec();
            if drawn && pixels.chunks_exact(4).all(|p| p[3] == 0) {
                // An old icon, with a mask in place of an alpha channel: the
                // mask is black where the icon is.
                bytes.fill(0);
                DrawIconEx(dc, 0, 0, icon, side as i32, side as i32, 0, null_mut(), DI_MASK);
                for (p, m) in pixels.chunks_exact_mut(4).zip(bytes.chunks_exact(4)) {
                    p[3] = if m[0] == 0 { 255 } else { 0 };
                }
            }
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            if !drawn {
                return None;
            }
            // Windows draws blue first and premultiplied; Neo wants red first and straight alpha.
            super::unpremultiply(&mut pixels);
            pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
            Some(pixels)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_of_a_kind_share_an_icon_and_programs_and_folders_have_their_own() {
        let (a, b) = (key(Path::new("/x/a.TXT"), false), key(Path::new("/y/b.txt"), false));
        assert_eq!(a, b, "one look-up for every text file");
        assert_eq!(a, "type:txt");
        assert_ne!(key(Path::new("/x/a"), true), key(Path::new("/x/b"), true), "each folder its own");
        let own = if cfg!(windows) {
            "exe"
        } else if cfg!(target_os = "macos") {
            "app"
        } else {
            "desktop"
        };
        assert_ne!(key(Path::new(&format!("/x/one.{own}")), false), key(Path::new(&format!("/x/two.{own}")), false), "each program its own");
    }

    #[test]
    fn a_file_that_is_not_there_has_no_thumbnail_and_nothing_breaks() {
        let gone = std::env::temp_dir().join("neo-icons-not-there.qqq");
        assert!(thumbnail(&gone, 64).is_none());
        // Its icon is its kind's, or none: either way nothing breaks.
        let _ = of_file(&gone, 32);
    }

    #[test]
    fn a_real_file_has_an_icon_of_the_size_asked_where_the_system_has_one() {
        let file = std::env::temp_dir().join(format!("neo-icons-real-{}.txt", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        if let Some(icon) = of_file(&file, 48) {
            assert_eq!((icon.width(), icon.height()), (48, 48));
        } else {
            // Only a Linux with no icon theme at all has none.
            assert!(cfg!(all(unix, not(target_os = "macos"))), "Windows and macOS always have an icon for a text file");
        }
        std::fs::remove_file(file).unwrap();
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn thumbnails_are_named_as_the_freedesktop_specification_says() {
        // The example the specification gives.
        assert_eq!(linux::uri(Path::new("/home/jens/photos/me.png")), "file:///home/jens/photos/me.png");
        assert_eq!(linux::cache_name(Path::new("/home/jens/photos/me.png")), "c6ee772d9e49320e97ec29a7eb5b1697.png");
        assert_eq!(linux::uri(Path::new("/a b/ü.pdf")), "file:///a%20b/%C3%BC.pdf");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_thumbnailer_is_read_and_its_command_filled_in() {
        let t = linux::Thumbnailer::parse("[Thumbnailer Entry]\nTryExec=sh\nExec=sh -c \"echo %i\" %o -s %s %u 100%%\nMimeType=application/pdf;application/x-pdf;\n").expect("read");
        assert_eq!(t.mimes, ["application/pdf", "application/x-pdf"]);
        let c = t.command(Path::new("/a b.pdf"), Path::new("/out.png"), 256).unwrap();
        let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, ["-c", "echo /a b.pdf", "/out.png", "-s", "256", "file:///a%20b.pdf", "100%"]);
        assert!(linux::Thumbnailer::parse("[Thumbnailer Entry]\nTryExec=no-such-program-here\nExec=x %o\nMimeType=a/b;\n").is_none(), "not installed");
    }
}
