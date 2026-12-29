# Neo

The toolkit, and what every Neo app shares: `neo` and `neo-theme` (widgets, layout and the theme), `neo-desktop` (settings, notifications, the shared settings panel, and the updater), `neo-term` (the terminal widget), `neo-video` (playing a video, for Videos and NeoCap), `neo-index` (how big every folder is, and what changed since: for NeoDisk, NeoShell and Apollo) and `neo-xtask` (installing, icons and releases). Each app is a repository of its own, which takes these at a tagged version:

- [Files](https://github.com/neo-desk/files): `neo-files`
- [NeoTerm](https://github.com/neo-desk/terminal): `neo-terminal`
- [Settings](https://github.com/neo-desk/settings): `neo-settings`
- [System Monitor](https://github.com/neo-desk/monitor): `neo-monitor`
- [NeoCal](https://github.com/neo-desk/calculator): `neo-calculator`
- [Photos](https://github.com/neo-desk/photos): `neo-photos`
- [Videos](https://github.com/neo-desk/videos): `neo-videos`
- [NeoCap](https://github.com/neo-desk/recorder): `neo-recorder`
- [Launcher](https://github.com/neo-desk/launcher): `neo-launcher`
- [NeoShell](https://github.com/neo-desk/shell): `neo-shell`
- [NeoDisk](https://github.com/neo-desk/disk): `neo-disk`
- [Apollo](https://github.com/neo-desk/apollo): `neo-apollo`
- [NeoCode](https://github.com/neo-desk/code): `neo-code`

```toml
neo = { git = "https://github.com/neo-desk/toolkit", tag = "v0.1.0" }
neo-desktop = { git = "https://github.com/neo-desk/toolkit", tag = "v0.1.0" }
```

A new version is a tag `vX.Y.Z` matching the workspace version; an app moves to it by changing the tag in its `Cargo.toml`.

## Settings

Every setting is in a TOML file in `~/.config/neo` (`%APPDATA%\Neo` on Windows; `$XDG_CONFIG_HOME` and `$NEO_CONFIG_DIR` override it), so whatever can be changed in an app can be changed in a file, and the other way about. `neo.toml` has what applies to the whole desktop, and `apps/<app>.toml` what is one app's own (`apps/neo-code.toml`, `apps/neo-apollo.toml`). Apps look for a change about once a second and take it up; what an app changes it changes in place, leaving comments, order and anything it does not know as they were. A file with a mistake in it is not read or written over until it is put right, and things stay as they were meanwhile. Settings ▸ About opens `neo.toml`.

```toml
[appearance]
scheme = "auto"            # auto, light, dark
accent = "royal"           # royal, teal, coral, amber, or a colour: "#e0569b"
radius = 14
text-scale = 1
reduce-motion = false

[appearance.glass]
enabled = true
opacity = 0.8
blur = 24

[notifications]
seconds = 5

[windows]
mode = "tiling"            # floating, tiling, scratchpad (on Neo's own desktop)
layout = "master-stack"    # master-stack, columns, grid, monocle
main-share = 0.55
main-windows = 1
gap = 8
margin = 8
new-window = "stack"       # stack, main
float = ["System Settings"]

[desktop]                  # Neo's own desktop, on Linux
picture = "/home/me/dusk.png"  # its picture; without one, a backdrop of its own
icon-theme = "Papirus"     # apps' icons; without one, GNOME's or KDE's choice

[scratchpad]               # with windows.mode = "scratchpad"
smallest = 0.22            # a window at the very edge, as a share of its size
reach = 0.2                # how far in from each side windows shrink

[trackpad]
reverse-scrolling = true   # what is on screen follows the fingers

[mouse]
reverse-scrolling = false

[startup]                  # false keeps a background app from starting at login
shell = true
launcher = true
```

Neo's own desktop starts the Launcher, NeoShell and NeoBar itself. Their login items say `NotShowIn=Neo;`, so only other desktops run them, and in a session of Neo's (`XDG_CURRENT_DESKTOP` names it, or `NEO_SOCKET` is set) they add none.

Settings kept in the older `.conf` files, and NeoCode's `settings.json`, are brought over the first time they are read; the old files are left where they are.

### Keys, rules, hooks and the `neo` command line

Every app has commands, each named for what it does (`code.open`, `files.go`, `recorder.screenshot`, `shell.tiling.focus-next`), and says what happens in it as events (`code.saved`, `files.trashed`, `recorder.recording-saved`). Beside its settings, any of the files above can bind keys to commands, set settings while a condition holds, and run a command when an event happens:

```toml
include = ["~/dotfiles/neo/keys.toml"]   # read first; this file wins

[vars]
leader = "space"           # used as $leader; mod is Cmd on macOS and Ctrl elsewhere unless set here

[keys]                     # keys to a command, or to a list of the command and its arguments
"mod+shift+o" = ["code.open", "~/notes/today.md"]
"mod+k" = "none"           # frees a key a file before bound

[keys.normal]              # only in that mode, in an app with modes (NeoCode's Vim and Helix keys)
"$leader g" = "code.git.refresh"

[[rule]]                   # settings that hold while every condition does
when = { path = "*.md" }
set = { editor.wrap = true }

[[hook]]                   # a command run when an event happens and its conditions hold
on = "code.saved"
when = { path = "*.rs" }
run = "code.format"

[when.os.windows]          # laid over everything else, on that system or that computer only
keys."mod+alt+t" = "code.terminal.toggle"

[when.host."chris-mac"]
editor.fontSize = 13
```

`neo.toml` is read first, then the app's own file, each after what it includes; the `[when.*]` blocks that hold are laid over the lot. A key bound twice does what the later file says, and every file's rules and hooks count. A key in a file comes before the app's own keys, but only for keys no part of the window has taken already, so the editor's and the terminal's own typing comes first. A mistake is named, with its file, and the rest is read. The `[when.*]` blocks that hold on a computer apply to every app there: the desktop's settings and each app's own are read with them laid over. Rules apply in apps that read their settings through `neo_desktop::live`, which keeps them as behaviors that follow what the app says is true now (the open file's path, the mode); each app takes this up as it moves to the reactive runtime. `neo get` answers with both.

`neo` drives the apps that are running, from a terminal or a script (`cargo install --path crates/neo-cli`, or `cargo install --git https://github.com/neo-desk/toolkit neo-cli`, puts it on the path). Each app listens on a socket only its user can reach.

```sh
neo run code.open src/main.rs 12     # run a command in the running app
neo watch code saved                 # its events as they happen, a JSON object a line
neo list commands code               # what an app offers (also events, keys, problems)
neo list apps                        # the apps running now
neo get code editor.wrap --path README.md   # a setting as it stands, after per-machine blocks and rules
neo config check                     # read every settings file and say what is wrong in them
```

Commands say what they take, what they give back and what they do, so that `neo`, Neo Flow's node editor and MCP clients can check and describe them. A signature with types in it is checked before the app sees the command, and an argument that does not fit is refused with why; `.effect` says whether a command only looks (`read`), changes something here (`change`) or reaches other people or can't be undone (`outward`); a query answers with a value:

```rust
Commands::new("neo-code", "code")
    .with("open", "path: path, line?: integer", "Opens PATH, at LINE.", |a| Ok(Msg::Open(a.path(0)?, a.optional(1, Args::number)?)))
    .effect(Effect::Change)
    .query("selection", "", "{path: path, text: text}", "The open file and what is selected in it.", |_, reply| Ok(Msg::Selection(reply)))
    .effect(Effect::Read)
    .event("saved", "path: path, language: text", "A file was saved.")
```

The types are `unit`, `bool`, `number`, `integer`, `text`, `path`, `url`, `time`, `image`, `file`, `json` and `any`, with `list T`, records `{a: T, b?: T}` and words joined by `|` (`auto|light|dark`); see `neo_desktop::control::schema`. A query's message holds a `Reply`; a reactive app answers through `Shared::answer`, and `neo run` prints the answer. `neo list commands APP --json` gives each command's arguments as JSON Schema. Argument text without a `:` (`PATH [LINE]`) still works, read as it comes, for apps not yet typed.

`neo-flow` runs flows: apps' events and commands, programs, timers and small combinators wired together in a `NAME.flow.toml` in the settings folder's `flows/`, and run in the background (`cargo install --path crates/neo-flow`). Each run is logged in SQLite, so `neo flow log NAME` shows every value and task, and a run cut short by a crash resumes without running again what had finished. `neo flow list`, `enable`, `run`, `status`, `stop` and `check` drive it. The format, the node kinds and their ports are described in `crates/neo-flow/src/graph.rs`; this is phase 1 of Neo Flow, and the node editor comes next.

Scripts, which would call commands and wait for events in a language rather than a file, are to be written in Idyll; see `docs/design/plugins-and-config.md`.

## Updates

Every app follows a channel of its own, stable to begin with. When it starts it looks at the newest release on that channel; if that is newer than itself, it fetches its own program, checks its SHA-256 against the manifest, and puts it in place of the installed one, which is what runs from the next time the app opens (Restart, in its settings, does that at once). NeoShell says so. While it runs it looks again every six hours, and a notification says when something new is out on its channel; that is installed the next time it starts. Changing to another channel takes whatever is newest there, the next time the app starts or from its settings. Each app's settings (⌘, or Ctrl+,) choose its channel, whether updates are installed on startup or only told of, and check or install now; Settings ▸ **Updates** chooses the channel of every app in one place. In `apps/<app>.toml`:

```toml
[updates]
channel = "nightly"   # stable, nightly
auto = true           # install on startup; false only says there is one
```

A program built with plain `cargo build` or `cargo run` is a build of one's own and never updates itself; `cargo xtask install` builds for stable unless told otherwise. `NEO_UPDATES=off` turns updating off, and `NEO_UPDATE_URL=<url>` takes releases from `<url>/<channel>/` instead of GitHub (a `file://` folder works), for trying a release out before it is published.

## Writing an app

A Neo app is a functional reactive program, run by [Armature](https://github.com/mcdearman/armature)'s reactive runtime. It is built once from its inputs: what its widgets send is an event, and time, the light or dark scheme and the window's focus are behaviors, values over continuous time. It gives back its view and title as behaviors made from them. A view that depends on time, an animation say, is drawn every frame while it moves and not at all once it has settled.

```rust
use neo::prelude::*;
use neo::{Inputs, Outputs, Reactive};

#[derive(Clone)]
enum Msg { Inc, Dec }

struct Counter;

impl Reactive for Counter {
    type Message = Msg;
    type Handle = ();
    fn build(self, io: Inputs<Msg>) -> (Outputs<Msg>, ()) {
        let n = io.ui.fold(0, |n, m| match m { Msg::Inc => n + 1, Msg::Dec => n - 1 });
        let mut out = Outputs::new(n.map(|n| {
            row().spacing(12.0)
                .push(button("−").on_press(Msg::Dec))
                .push(text(n.to_string()).role(TextRole::Heading))
                .push(button("+").on_press(Msg::Inc))
                .into()
        }));
        neo::themed(&mut out, &neo::system_scheme(&io.scheme).map(|scheme| Theme { scheme, ..Theme::default() }));
        (out, ())
    }
}

fn main() -> Result<(), neo::Error> { neo::run_reactive(Counter) }
```

For a fuller walk through, with time, laps, a setting from the settings file and named commands, see [the stopwatch tour](docs/frp-tour.md) (`cargo run -p neo-desktop --example stopwatch`). To try each idea live, run the interactive tour, a Neo app that explains FRP page by page: `cargo run -p neo-desktop --example frp-tour`.

An app written in the Elm architecture, with its state in its own type, `update` applying messages and `view` describing the interface, implements `neo::App` and runs with `neo::run`. It runs on the same runtime: its state is a fold of `update` over its messages, and its view a behavior read from that state. The apps move from that to the form above one at a time.

## Crates

Neo is built on [Armature](https://github.com/mcdearman/armature), a GUI framework with no look of its own, which supplies the windows, input, layout, renderer and test harness. Cargo fetches it at the revision `Cargo.toml` names, so nothing needs cloning. To work on both at once, clone Armature next to this repository and copy `.cargo/local.toml.example` to `.cargo/local.toml`, which builds against that checkout instead; a change to Armature that Neo is to use is pushed there and the revision here moved on to it../armature`); the workspace finds it there.

An app that draws a picture of its own, a game say, can share the window's graphics device: `App::graphics` hands it the device and queue (made with whatever `App::wanted_features` and `App::wanted_limits` asked for), `App::step` is called before each frame so it can draw its own first, `Image::from_texture` shows a texture it draws into, and the `viewport` widget puts that picture among Neo's widgets, reports its size and scale, and passes on the pointer and keys while it has the keyboard, holding the pointer for looking around if asked.

`dock` arranges panels in a window: side by side, one above another, or behind one another as tabs. The arrangement is a `Dock` value the app keeps; the widget shows it and hands back what it would be after a tab is chosen, a bar between groups is dragged, or a tab is dragged onto another group or to one side of it. `Dock::encode` writes it as a line of text (`row(0.25, tabs(*scene, assets), column(0.7, tabs(*view), tabs(*console, log)))`) to keep in a settings file, and `Dock::parse` reads it back. Drawn `TabStyle::Flat` (`dock(..).tabs(TabStyle::Flat)`), tabs are plain rectangles parted by lines, the one in front marked along its top and open to its panel, and groups meet at a hairline with no room between; the default keeps each group a card with its tabs as pills.

`tree` shows things inside things, from `TreeNode`s that carry an ID of the app's own: rows open and close, one is selected with the pointer or the arrow keys, a name is edited where it stands (a double click, Enter or F2), and a row is dragged into another or between two. Which rows are open, which is selected and what is being typed are the app's to keep; the widget says what was done. A tree made `draggable` carries a row's ID out of it, and `drop_area` is somewhere to let go of what is carried: it takes values of the kind it is for, shows it would while one is over it, and says what was dropped and where.

For the properties of things: `number_field` is a number dragged like a slider with no ends, nudged with the arrow keys or typed over, kept to a step and a range, and saying when a drag begins and ends; `vector_field` is one to each part of a vector, named and coloured as axes; `reference_field` stands for something else, an entity or a file, and is clicked to choose another. The plane of shades, the strip of hues and the hex codes that Settings picks a colour with (`Plane`, `shades`, `hues`, `Hsv`, `hex`, `parse_hex`) are in the toolkit for any app, and `color_field` is the whole of it in one: a swatch and its code that opens where it stands into the plane and the strip, picked from by dragging or given as a code.

For a conversation: `transcript` shows what has been said (`Said`, by `Speaker::You`, `Them` or a `Note`), scrolling and kept at its end as more arrives; `prompt` is a few lines of prose to write the next thing in, wrapped to its width and growing with what is written, where Enter sends it and Shift with Enter starts a new line. `conversation` is the same for something that works as it answers: among what is said are the tools it uses, each a row that opens to show what it was given and what came back (text, or a picture), and what it asks leave for, with a button to each answer. Both stay at their end as more arrives, and stay where they are put when scrolled back to read. What whoever answers says is read as Markdown: `markdown` shows headings, lists, bold and italic, inline code, fenced code in its language's colours, quotes and rules, and tells the app the address of a link that is clicked; what is still arriving, with a fence or a pair of stars not yet closed, is shown as far as it goes.

| Crate | Role |
|---|---|
| `neo-theme` | Neo's design tokens: palettes, surface materials, type scale, bundled fonts and 1,539 Lucide icons. |
| `neo` | The Neo toolkit: themed controls (buttons, inputs, toggles, sliders, menus, the code editor), the Neo title bar, and the `App` trait the apps implement, built on `armature`. |
| `neo-desktop` | What the apps share: the appearance file and live reload, file helpers (standard folders, sizes, dates, Trash, open with the default app) and common layout pieces such as the sidebar and settings rows. |
| `neo-term` | A terminal to put in an app: a shell in a pty, its screen, and the widget that shows it. NeoTerm and NeoCode's Ctrl+Tab panel are both this. |
| `neo-cli` | `neo`, the command line that runs commands in the apps that are running, watches their events and reads their settings. |
| `neo-xtask` | The project tasks for a repository of Neo apps (installing, icons, packing releases), behind `cargo xtask`, which is a few lines naming the apps. |
| `apps/*` | The desktop apps above, one binary each. |

### One repository to each app

`tools/split.py --org ORG` makes a repository for each app and one, `toolkit` (or `--shared NAME`), for what they share (`neo`, `neo-theme`, `neo-desktop` with the updater, `neo-term`, `neo-xtask`), each with the history of its files, in `target/split`, and checks that each app builds against the shared one made beside it. The shared one is tagged `v<version>`, and each app takes it from `github.com/ORG/toolkit` at that tag, so an app moves to a newer toolkit by changing the tag in its `Cargo.toml`. Each app's repository has its own `cargo xtask`, its icons and desktop entry, and its own release workflow, so it is released, and updates itself, on its own. Apollo keeps `neo-apollo-core`. With `--push` it pushes each to `github.com/ORG/<name>`, which must be there and empty (`toolkit`, `files`, `terminal`, `settings`, `monitor`, `calculator`, `photos`, `videos`, `recorder`, `launcher`, `shell`, `disk`, `apollo`, `code`). It needs `git-filter-repo` (`pip install git-filter-repo`).

### Widgets

Text, Icon, Picture, Container, Row, Column, Stack, Space, Divider, Scrollable, MouseArea, PopupMenu, Button (raised, accent, ghost, round), Toggle, Checkbox, Slider, Segmented, TextInput, TextEditor, ProgressBar, Gauge and Sparkline.

An app's menu bar comes from `App::menus`: a list of `Menu`s holding `MenuEntry`s, each with an optional `Shortcut`. macOS shows them in its own menu bar at the top of the screen; on Windows and Linux Neo draws them in the title bar. Entries without a message are greyed out, and a shortcut works whether or not its menu is open. `App::app_menu` holds entries about the app as a whole, such as Settings: macOS puts them under the app's name, and elsewhere they follow the first menu.

Every Neo app has **Settings…** there (Cmd/Ctrl+,), opening a panel with that app's own settings. One of them is in every app: **Glass window**, which makes that one app's window solid while the rest of the desktop stays glass. `neo_desktop::Desktop` supplies the entry, the panel and the setting; an app adds its own rows.

Apps tell the user things through NeoShell: `neo_desktop::notify::Notification::new(title, body).image(path).reveal(path).send()` returns false if NeoShell is not running, so the app can say it another way. **Reduce motion** in Settings turns off the sliding and the screenshot flash.

TextEditor edits an app-owned `Document`. It supports undo and redo, auto-indent, word motions, the clipboard, and syntax highlighting. Rust, TOML and Markdown have readers of their own; a general-purpose one covers C, C++, C#, CSS, Go, Haskell, Java, JavaScript, JSON, Koka, Kotlin, Lua, OCaml, PHP, Python, Ruby, shell scripts, Swift, TypeScript, YAML and Zig, knowing each one's comments, strings, keywords and built-in types. It is a good guess, not a parser; a language server's colours go over it where there is one.

A document can be driven by standard, Vim or Helix keys: `Document::set_keymap(Keymap::Vim)`, and `Document::mode_status` gives a status bar the mode, pending keys and messages for either.

**Vim** (`Keymap::Vim`):

- **Modes:** Normal, Insert, Visual, Visual Line and Visual Block (`Ctrl-v`, with `I`, `A`, `c`, `r` and block paste).
- **Editing:** counts; `d c y > < gu gU g~` with motions and text objects; `x D C s S r J gJ ~ p P`; `u` and `Ctrl-r`; `.` repeat, including Visual changes and a new count; counted inserts such as `3ix<Esc>`.
- **Registers:** `"a`–`"z` (uppercase appends), `"0`–`"9`, `"-`, `"_`, `".`, `":`, `"/`, and `"+`/`"*` for the system clipboard. `:set clipboard=unnamedplus` makes `y` and `p` use the clipboard. In Insert mode, `Ctrl-r {reg}` pastes a register.
- **Macros and marks:** `q{reg}`…`q`, `@{reg}`, `@@`, `@:`; `m{a-z}`, `'x`, `` `x ``, `''`, `'<`, `'>`, `'.`, `gv`, `gi`.
- **Search and Ex:** `/ ? n N * #` with Rust regex syntax plus Vim's `\<`, `\>` and `\c`; `:s/pat/rep/gi` with `&`, `\1` and `\n`; ranges (`%`, `N,M`, `.`, `$`, `'<,'>`, `+N`); `:d :y :> :< :j :{line}`; `:set ic scs`; `:reg`, `:marks`; `:w :q :q! :wq :x`.
- **Scrolling:** `Ctrl-d u f b e y`, `zz zt zb` and `H M L`, using the editor's real height.

**Helix** (`Keymap::Helix`), where you select first and then act:

- **Modes:** Normal, Insert and Select (`v`). Outside Insert there is always a selection at least one character wide.
- **Moving and selecting:** counts; `h j k l`; `w b e W B E`, which select what they pass; `f t F T`; `gg ge gh gl gs gt gc gb` and `G`; `x` and `X` for lines; `%` for everything; `;` to collapse and `Alt-;` to flip; `mm`, and the text objects `mi` and `ma` with `w W p ( [ { < " ' `` ` ``.
- **Changing:** `i a I A o O`; `d` and `c` (`Alt-d` and `Alt-c` skip the yank); `y p P R`; `r`; `~`, `` ` `` and ``Alt-` `` for case; `> <`; `J`; `u` and `U`; surround with `ms`, `md` and `mr`.
- **Registers and clipboard:** `"a` and other named registers; `Space y`, `Space p`, `Space P` and `Space R` for the system clipboard.
- **Search and commands:** `/ ? n N *` with Rust regex syntax; `:w :q :q! :wq :x` and `:{line}`.
- **Scrolling:** `Ctrl-d u f b`, `zz zt zb zj zk`.
- **Several selections:** every motion and change applies to each one, and they merge when they come to overlap. `C` and `Alt-C` copy a selection to the next or previous line; `s` selects matches of a pattern inside the selections and `S` splits on them; `Alt-s` splits into lines; `_` trims blank space; `,` keeps only the main selection and `Alt-,` drops it; `(` and `)` choose which is the main one. Yanking takes one piece per selection and pasting gives each its own. In Select mode `n` adds the next match.
- **Not included:** macros; the jump list; `.` repeat; aligning selections (`&`).

The application carries out `:w` and `:q` from either keymap through `Document::take_vim_requests`.

### How it works

- **Surfaces, not colours.** Widgets ask the theme to paint a role such as card, raised, pressed, well, inset or accent. How each role looks is decided in one place, in `Theme::paint`.
- **Windows that follow app state.** `App::window_state` says whether the window is shown, on top, or bare and see-through; `on_close` lets an app hide instead of quitting; `on_window_frame` tells it where the window is. Recorder uses all three.
- **Messages from anywhere.** `App::start` hands the app a `Proxy` that sends messages from other threads, such as the terminal's pty reader, and wakes the event loop. Widgets can report layout results, such as the terminal's size in cells, with `Cx::defer`.
- **Widget state survives rebuilds.** Hover, focus, caret and animation state is keyed by tree position, or by an explicit `.key()`.
- **Browser-style blending.** The canvas is sRGB-encoded and blends in sRGB space, so it matches the HTML mock-ups.
- **Accessibility.** Keyboard focus with Tab and Shift+Tab, visible focus rings, contrast tested against WCAG AA, larger text and reduced motion.

## Platform support

| | Rendering | Glass blur | Title bar |
|---|---|---|---|
| Linux, Wayland | Vulkan / GL | KDE blur protocol over the whole window for now; translucent elsewhere | Neo, with edge resizing |
| Linux, X11 | Vulkan / GL | Translucent, no blur | Neo, with edge resizing |
| macOS | Metal | Clear Liquid Glass on macOS 26+, HUD blur before that; both clipped to Neo's corner radius | Neo, with native shadow and resizing |
| Windows 10/11 | DX12 / Vulkan | Acrylic (Windows 11 rounds it with its own 8px corner) | Neo, with edge resizing |

Blur strength is adjustable on macOS and for in-window glass everywhere. Windows acrylic and KDE's blur have no strength setting. On macOS, Neo sets the radius on the system glass's backdrop filter. That key is undocumented, so if a macOS update renames it, the slider stops affecting the window blur and the system default applies.

Tested so far: macOS, both running and with the test suite. Linux and Windows type-check (`cargo check --target …`) but have not been run yet.

## Roadmap

See [docs/ROADMAP.md](docs/ROADMAP.md): from apps that run on any distro, to a Neo session on an existing distro, to a Neo distribution.
