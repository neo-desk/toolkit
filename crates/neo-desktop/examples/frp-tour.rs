//! A tour of FRP in Neo, as a Neo app: each page explains one idea beside a
//! live piece of the app that is built that way, so you can press, drag and
//! edit and watch the values move.
//!
//!     cargo run -p neo-desktop --example frp-tour
//!     cargo run -p neo-desktop --example frp-tour -- --snapshot target/snapshots
//!
//! The pages are also the code: each `page_*` function below builds what
//! its page shows, from the same calls its text describes. The stopwatch
//! example (`examples/stopwatch.rs`, walked through in `docs/frp-tour.md`)
//! is the same ideas in a whole small app.

use std::path::PathBuf;
use std::time::Duration;

use neo::frp::{Behavior, Event};
use neo::prelude::*;
use neo::{Inputs, Outputs, Reactive, Size};
use neo_desktop::config::{self, File};
use neo_desktop::control::{Commands, Effect};
use neo_desktop::live::{Known, KnownExt, Live};
use neo_desktop::reactive::Shared;
use neo_desktop::{Desktop, DesktopMsg};
use serde_json::json;

const PAGES: [&str; 6] = ["Events", "State is a fold", "Behaviors move with time", "Switch", "Events out and commands", "Settings are behaviors"];

#[derive(Clone, Debug)]
enum Msg {
    Page(usize),
    // Events
    Tap(&'static str),
    // State is a fold
    Inc,
    Dec,
    Zero,
    // Behaviors move with time
    Target(f32),
    Wave(bool),
    // Switch
    Toggle,
    Reset,
    // Events out and commands
    Ping,
    Say(String),
    // Settings are behaviors
    Draft(String),
    Save,
    Desktop(DesktopMsg),
}

/// What the tour can be asked to do by name, from `neo run tour.…`, a key
/// in its settings file or a hook; and what it says happened.
fn commands() -> Commands<Msg> {
    Commands::new("neo-frp-tour", "tour")
        .with("page", "n: integer", "Turns to page N (1 is the first).", |a| Ok(Msg::Page((a.number(0)? as usize).saturating_sub(1).min(PAGES.len() - 1))))
        .effect(Effect::Change)
        .add("ping", "Pings, as the Ping button does.", || Msg::Ping)
        .effect(Effect::Change)
        .with("say", "text: text", "Shows TEXT on the Events out page.", |a| Ok(Msg::Say(a.text(0)?)))
        .effect(Effect::Change)
        .event("ping", "number: integer", "Ping was pressed, or tour.ping run.")
        .desktop(Msg::Desktop)
}

/// The tour, as it starts. The settings files are named so that tests can
/// give it files of their own.
struct Tour {
    desktop: Desktop,
    desktop_file: PathBuf,
    own_file: PathBuf,
}

impl Tour {
    fn new() -> Self {
        Self { desktop: Desktop::load(), desktop_file: config::desktop_path(), own_file: config::app_path("neo-frp-tour") }
    }
}

/// What a running tour hands back, for tests to look at.
#[cfg_attr(not(test), allow(dead_code))]
struct Running {
    page: Behavior<usize>,
    count: Behavior<i64>,
    greeting: Behavior<String>,
    shared: Shared<Msg>,
}

impl Reactive for Tour {
    type Message = Msg;
    type Handle = Running;

    fn build(self, io: Inputs<Msg>) -> (Outputs<Msg>, Running) {
        let desktop_msgs = io.ui.filter_map(|m| if let Msg::Desktop(d) = m { Some(d) } else { None });
        let shared = Shared::with(&io, self.desktop, commands(), desktop_msgs);
        let page = io.ui.filter_map(|m| if let Msg::Page(p) = m { Some(p) } else { None }).hold(0);

        let (count, count_view) = page_fold(&io);
        let settings = page_settings(&io, &shared, &page, self.desktop_file, self.own_file);
        let greeting = settings.1.clone();
        let pages: Vec<Behavior<Element<Msg>>> = vec![page_events(&io), count_view, page_time(&io), page_switch(&io), page_out(&io, &shared), settings.0];

        // Only the page on screen is sampled: `switch` follows the one that
        // `page` picks, so a wave or a stopwatch on another page draws no
        // frames while you are not looking at it.
        let current = page.map(move |p| pages[p].clone()).switch();

        let view = page.zip(&current, |p, content| (p, content)).zip(&frames_per_second(&io), |(p, content), fps| frame(p, content, fps));
        let mut out = Outputs::new(shared.with_settings(&view, "Tour Settings", Msg::Desktop));
        out.title = page.map(|p| format!("{} — FRP tour", PAGES[p]));
        out.window = WindowSettings { size: Size::new(980.0, 640.0), min_size: Some(Size::new(760.0, 520.0)), app_id: Some("org.neo.FrpTour".into()), ..Default::default() };
        out.on_key = shared.on_key(|_| None);
        shared.dress(&mut out, &io, Msg::Desktop);
        // The tour's own look: always dark, with a warm accent, whatever the
        // desktop's scheme. Only this app; other Neo apps keep theirs.
        neo::themed(&mut out, &shared.theme(&io).map(|t| Theme { scheme: Scheme::Dark, accent: Accent::Custom { light: Color::hex(0xB4532F), dark: Color::hex(0xD97757) }, ..t }));
        (out, Running { page, count, greeting, shared })
    }
}

/// How many frames were drawn in the last second, read once a second.
/// Frames are drawn only while something on screen is moving, so this is
/// 0 or 1 while all is still (1: this number itself changing) and the
/// display's rate while something moves.
fn frames_per_second(io: &Inputs<Msg>) -> Behavior<u64> {
    let drawn = io.frames.fold(0u64, |n, _| n + 1);
    // Each second: the count now, and how far it moved since the last.
    let ticks = Event::every(Duration::from_secs(1)).snapshot(&drawn, |(), n| n);
    ticks.fold((0u64, 0u64), |&(last, _), n| (n, n - last)).map(|(_, fps)| fps)
}

// The look: flat fills with no borders or shadows, and controls shaped as
// rounded pills. These are plain colours on containers and buttons, local
// to this example; the toolkit's own surfaces are left as they are.
const SIDEBAR: u32 = 0x1F1E1D;
const PANEL: u32 = 0x2A2927;
const CHIP: u32 = 0x393835;
const PILL: f32 = 999.0;

/// A secondary action: a flat pill.
fn pill(label: &str, msg: Msg) -> Element<Msg> {
    container(button(label).kind(ButtonKind::Ghost).radius(PILL).padding([8.0, 16.0]).width(Length::Fill).on_press(msg))
        .background(Background::Color(Color::hex(CHIP)))
        .radius(PILL)
        .width(Length::Fill)
        .into()
}

/// The main action: a pill filled with the accent.
fn primary(label: &str, msg: Msg) -> Element<Msg> {
    button(label).kind(ButtonKind::Accent).radius(PILL).padding([8.0, 16.0]).width(Length::Fill).on_press(msg).into()
}

/// A flat, rounded panel a shade lighter than the window, which is the dark theme's own.
fn panel(child: impl Into<Element<Msg>>) -> Container<Msg> {
    container(child).background(Background::Color(Color::hex(PANEL))).radius(20.0)
}

/// The window: the pages down the side, the page, and the frame counter.
fn frame(page: usize, content: Element<Msg>, fps: u64) -> Element<Msg> {
    let mut side = column().spacing(4.0).width(230.0).height(Length::Fill).padding(12.0);
    side = side.push(text("FRP in Neo").role(TextRole::Title)).push(Space::new(0.0, 8.0));
    for (i, name) in PAGES.iter().enumerate() {
        let item = button(format!("{}. {name}", i + 1)).kind(ButtonKind::Ghost).radius(PILL).padding([6.0, 14.0]).width(Length::Fill).align_x(Align::Start).on_press(Msg::Page(i));
        // The page on screen is a filled pill; the others are bare text.
        let fill = if i == page { Background::Color(Color::hex(CHIP)) } else { Background::None };
        side = side.push(container(item).background(fill).radius(PILL).width(Length::Fill));
    }
    side = side.push(Space::fill_y()).push(text(format!("Frames drawn in the last second: {fps}")).role(TextRole::Caption).tone(Tone::Muted)).push(
        text(if fps > 10 { "Something on screen is moving, so every frame is drawn." } else { "Nothing is moving: a frame is drawn only when something changes." })
            .role(TextRole::Caption)
            .tone(Tone::Muted),
    );
    row().width(Length::Fill).height(Length::Fill).push(container(side).background(Background::Color(Color::hex(SIDEBAR))).height(Length::Fill)).push(content).into()
}

/// A page: its title and explanation on the left, the live piece on the right.
fn page(title: &str, words: &str, live: Element<Msg>) -> Element<Msg> {
    let explain = column().spacing(12.0).width(Length::Portion(5)).push(text(title).role(TextRole::Heading)).push(markdown(words));
    row()
        .spacing(20.0)
        .padding(20.0)
        .width(Length::Fill)
        .height(Length::Fill)
        .push(scrollable(explain).width(Length::Portion(5)).height(Length::Fill))
        .push(panel(live).padding(20.0).width(Length::Portion(4)))
        .into()
}

fn label(s: &str) -> Element<Msg> {
    text(s).role(TextRole::Label).tone(Tone::Muted).into()
}

// 1. Events ------------------------------------------------------------

const EVENTS: &str = "An **event** is something that happens at moments: a button pressed, a key, a command. \
Every message the app's widgets send arrives in one event, `io.ui`.

```rust
let taps = io.ui.filter_map(|m| match m {
    Msg::Tap(c) => Some(c),
    _ => None,
});
let log = taps
    .snapshot(&io.time, |c, t| (t, c))
    .fold(vec![], |log, e| {
        /* e first, then the last 5 */
    });
```

`filter_map` keeps the messages this page cares about. `snapshot` reads a behavior, here time, at the moment of each occurrence. \
Press the buttons: each press is one occurrence, with the time it happened.";

fn page_events(io: &Inputs<Msg>) -> Behavior<Element<Msg>> {
    let taps = io.ui.filter_map(|m| if let Msg::Tap(c) = m { Some(c) } else { None });
    let log = taps.snapshot(&io.time, |c, t| (t, c)).fold(Vec::<(f64, &'static str)>::new(), |log, e| {
        let mut log = log.clone();
        log.insert(0, e);
        log.truncate(6);
        log
    });
    log.map(|log| {
        let buttons = ["Red", "Green", "Blue"].into_iter().fold(row().spacing(8.0).width(Length::Fill), |r, c| r.push(pill(c, Msg::Tap(c))));
        let mut list = column().spacing(6.0).width(Length::Fill);
        if log.is_empty() {
            list = list.push(text("No occurrences yet.").tone(Tone::Muted));
        }
        for (t, c) in log {
            list = list.push(row().width(Length::Fill).push(text(c).role(TextRole::Strong)).push(Space::fill_x()).push(text(format!("at {t:.2} s")).mono().tone(Tone::Muted)));
        }
        page("Events", EVENTS, column().spacing(14.0).width(Length::Fill).push(buttons).push(label("Occurrences, newest first")).push(list).into())
    })
}

// 2. State is a fold ---------------------------------------------------

const FOLD: &str = "State is not a variable that handlers change. It is a **behavior** made from events by `fold`: \
it starts at a value, and at each occurrence becomes a function of what it was.

```rust
let count = io.ui.fold(0, |n, m| match m {
    Msg::Inc => n + 1,
    Msg::Dec => n - 1,
    Msg::Zero => 0,
    _ => *n,
});
let squared = count.map(|n| n * n);
let parity = count.map(|n| {
    if n % 2 == 0 { \"even\" } else { \"odd\" }
});
```

`count` is a *step* behavior: flat between presses. `squared` and `parity` are made from it with `map`, once, when the app starts. \
Nothing updates them by hand: whenever `count` changes, everything made from it has changed too.";

fn page_fold(io: &Inputs<Msg>) -> (Behavior<i64>, Behavior<Element<Msg>>) {
    let count = io.ui.fold(0i64, |n, m| match m {
        Msg::Inc => n + 1,
        Msg::Dec => n - 1,
        Msg::Zero => 0,
        _ => *n,
    });
    let squared = count.map(|n| n * n);
    let parity = count.map(|n| if n % 2 == 0 { "even" } else { "odd" });
    let view = count.zip(&squared, |n, s| (n, s)).zip(&parity, |(n, s), p| {
        let buttons = row().spacing(8.0).width(Length::Fill).push(pill("−", Msg::Dec)).push(pill("Zero", Msg::Zero)).push(pill("+", Msg::Inc));
        let value =
            |name: &str, v: String| -> Element<Msg> { row().width(Length::Fill).push(text(name).mono().tone(Tone::Muted)).push(Space::fill_x()).push(text(v).mono().role(TextRole::Title)).into() };
        let live = column().spacing(14.0).width(Length::Fill).push(buttons).push(value("count", n.to_string())).push(value("squared", s.to_string())).push(value("parity", p.to_string()));
        page("State is a fold", FOLD, live.into())
    });
    (count, view)
}

// 3. Behaviors move with time -------------------------------------------

const TIME: &str = "A behavior is a value at **every** moment, not only when something happens. `io.time` is time itself.

```rust
let target = io.ui
    .filter_map(/* the slider's values */)
    .hold(0.5);
let eased = target.approach(0.5, 0.8);

let wave = on
    .map(move |on| if on {
        time.map(|t| (t * 2.0).sin())
    } else {
        Behavior::constant(0.0)
    })
    .switch();
```

Drag the slider: `target` jumps, and `eased` follows it smoothly, a whole step taking 0.8 s. \
Turn on the wave: it is a function of time while on, and a constant while off.

Watch the frame counter at the bottom left. A behavior knows whether it is *moving*. \
While `eased` is on its way or the wave is on, frames are drawn; once all is still, none are.";

fn page_time(io: &Inputs<Msg>) -> Behavior<Element<Msg>> {
    let target = io.ui.filter_map(|m| if let Msg::Target(v) = m { Some(v as f64) } else { None }).hold(0.5);
    let eased = target.approach(0.5, 0.8);
    let on = io.ui.filter_map(|m| if let Msg::Wave(w) = m { Some(w) } else { None }).hold(false);
    let time = io.time.clone();
    let wave = on.map(move |on| if on { time.map(|t| (t * 2.0).sin()) } else { Behavior::constant(0.0) }).switch();
    target.zip(&eased, |t, e| (t, e)).zip(&on.zip(&wave, |o, w| (o, w)), |(t, e), (o, w)| {
        let live = column()
            .spacing(12.0)
            .width(Length::Fill)
            .push(label("target, from the slider"))
            .push(slider(0.0..=1.0, t as f32, Msg::Target).width(Length::Fill))
            .push(label(&format!("eased = target.approach(…)   {e:.3}")))
            .push(progress_bar(e as f32).width(Length::Fill))
            .push(Space::new(0.0, 8.0))
            .push(row().spacing(10.0).align(Align::Center).push(toggle(o, Msg::Wave)).push(text("Wave")))
            .push(label(&format!("wave   {w:.3}")))
            .push(progress_bar((w * 0.5 + 0.5) as f32).width(Length::Fill));
        page("Behaviors move with time", TIME, live.into())
    })
}

// 4. Switch -------------------------------------------------------------

const SWITCH: &str = "`switch` turns a behavior *of behaviors* into a behavior: it follows whichever one the outer behavior holds now. \
This stopwatch is built with it.

```rust
let watch = io.ui
    .snapshot(&io.time, |m, t| (m, t))
    .fold(Watch::default(), |w, (m, t)| {
        w.step(&m, t)
    });

let elapsed = watch
    .map(move |w| match w.since {
        Some(_) => time.map(move |t| w.at(t)),
        None => Behavior::constant(w.banked),
    })
    .switch();
```

Running, the time shown is a function of time. Stopped, it is a constant, which does not move, so nothing is drawn. \
The whole tour uses `switch` too: only the page on screen is followed, so this stopwatch draws nothing while you are on another page.";

#[derive(Clone, Debug, Default, PartialEq)]
struct Watch {
    since: Option<f64>,
    banked: f64,
}

impl Watch {
    fn at(&self, t: f64) -> f64 {
        self.banked + self.since.map_or(0.0, |s| t - s)
    }

    fn step(&self, m: &Msg, t: f64) -> Watch {
        let mut w = self.clone();
        match m {
            Msg::Toggle => match w.since.take() {
                Some(s) => w.banked += t - s,
                None => w.since = Some(t),
            },
            Msg::Reset => w = Watch::default(),
            _ => {}
        }
        w
    }
}

fn page_switch(io: &Inputs<Msg>) -> Behavior<Element<Msg>> {
    let watch = io.ui.snapshot(&io.time, |m, t| (m, t)).fold(Watch::default(), |w, (m, t)| w.step(&m, t));
    let time = io.time.clone();
    let elapsed = watch
        .map(move |w| match w.since {
            Some(_) => time.map(move |t| w.at(t)),
            None => Behavior::constant(w.banked),
        })
        .switch();
    watch.zip(&elapsed, |w, e| {
        let running = w.since.is_some();
        let live = column()
            .spacing(14.0)
            .width(Length::Fill)
            .push(text(format!("{e:.2} s")).mono().role(TextRole::Display).align(Align::Center).width(Length::Fill))
            .push(progress_bar(((e % 10.0) / 10.0) as f32).width(Length::Fill))
            .push(row().spacing(8.0).width(Length::Fill).push(pill("Reset", Msg::Reset)).push(primary(if running { "Stop" } else { "Start" }, Msg::Toggle)))
            .push(label(if running { "elapsed follows time.map(…)" } else { "elapsed is a constant" }));
        page("Switch", SWITCH, live.into())
    })
}

// 5. Events out and commands -----------------------------------------------

const OUT: &str = "An app says what happened as events of its own, and can be told what to do by name.

```rust
let pings = io.ui
    .filter(|m| matches!(m, Msg::Ping));
let number = pings.fold(0, |n, _| n + 1);
let numbered = pings
    .snapshot(&number, |_, n| n + 1);
shared.emit(&numbered, \"ping\", |n| {
    json!({ \"number\": n })
});
```

`emit` sends each occurrence out, to `neo watch` and to hooks in the settings file. Try, in a terminal:

```sh
neo watch tour ping
neo run tour.ping
neo run tour.say \"hello from the shell\"
neo run tour.page 3
```

A command arrives in `io.ui` exactly as a button press does, so the network above handles it with no extra code.";

fn page_out(io: &Inputs<Msg>, shared: &Shared<Msg>) -> Behavior<Element<Msg>> {
    let pings = io.ui.filter(|m| matches!(m, Msg::Ping));
    let number = pings.fold(0u64, |n, _| n + 1);
    // `snapshot` reads `number` from just before this ping, so add one.
    shared.emit(&pings.snapshot(&number, |_, n| n + 1), "ping", |n| json!({ "number": n }));
    let said = io.ui.filter_map(|m| if let Msg::Say(s) = m { Some(s) } else { None }).hold(String::new());
    number.zip(&said, |n, s| {
        let live = column()
            .spacing(14.0)
            .width(Length::Fill)
            .push(primary("Ping", Msg::Ping))
            .push(row().width(Length::Fill).push(text("pings").mono().tone(Tone::Muted)).push(Space::fill_x()).push(text(n.to_string()).mono().role(TextRole::Title)))
            .push(label("Last said with tour.say"))
            .push(text(if s.is_empty() { "Nothing yet.".to_string() } else { s }).role(TextRole::Title));
        page("Events out and commands", OUT, live.into())
    })
}

// 6. Settings are behaviors ------------------------------------------------

const SETTINGS: &str = "A setting is a behavior too. `Live` reads the app's settings file, and reads it again whenever it changes, \
so whatever is made from a setting changes as soon as the file is saved, by this app or by hand.

```rust
let live = Live::new(
    \"neo-frp-tour\", &shared.poll);
let known = page.map(|p| {
    Known::new().with(\"page\", p + 1)
});
let greeting = live
    .setting(\"greeting\", &known);
```

Type a greeting and press Save. Save does not change `greeting`: it writes the file, an effect run by `listen`. \
`greeting` changes when `Live` reads the file back, which is what you see on the right.

Rules in the file are matched against `known`. With this, the greeting differs on the first page:

```toml
greeting = \"Hello\"

[[rule]]
when = { page = \"1\" }
set = { greeting = \"Welcome!\" }
```";

fn page_settings(io: &Inputs<Msg>, shared: &Shared<Msg>, page_no: &Behavior<usize>, desktop_file: PathBuf, own_file: PathBuf) -> (Behavior<Element<Msg>>, Behavior<String>) {
    let live = Live::at(desktop_file, own_file.clone(), &shared.poll);
    let known = page_no.map(|p| Known::new().with("page", p + 1));
    let greeting = live.setting("greeting", &known).map(|v| v.and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default());
    let draft = io.ui.filter_map(|m| if let Msg::Draft(s) = m { Some(s) } else { None }).hold(String::new());

    // An effect: each Save writes the draft into the file. Nothing in the
    // network is changed here; the file is, and `live` notices.
    let file = own_file.clone();
    io.ui
        .filter(|m| matches!(m, Msg::Save))
        .snapshot(&draft, |_, d| d)
        .listen(move |d| {
            let mut f = File::open(file.clone());
            f.set(&["greeting"], d);
            if let Err(e) = f.save() {
                eprintln!("frp-tour: could not save {}: {e}", file.display());
            }
        })
        .forever();

    let view = draft.zip(&greeting, move |d, g| {
        let live = column()
            .spacing(12.0)
            .width(Length::Fill)
            .push(label("Your greeting"))
            .push(text_input("Type a greeting", d).on_input(Msg::Draft).on_submit(Msg::Save))
            .push(primary("Save to the settings file", Msg::Save))
            .push(Space::new(0.0, 8.0))
            .push(label("greeting, as read back from the file"))
            .push(text(if g.is_empty() { "(not set)".to_string() } else { g }).role(TextRole::Heading))
            .push(text(own_file.display().to_string()).mono().role(TextRole::Caption).tone(Tone::Muted));
        page("Settings are behaviors", SETTINGS, live.into())
    });
    (view, greeting)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--snapshot") {
        snapshots(PathBuf::from(args.get(i + 1).cloned().unwrap_or_else(|| "target/snapshots".into())));
        return;
    }
    if let Err(e) = neo::run_reactive(Tour::new()) {
        eprintln!("frp-tour: {e}");
        std::process::exit(1);
    }
}

fn harness(tour: Tour) -> neo::testing::ReactiveHarness<Tour> {
    neo::testing::reactive(tour, Size::new(980.0, 640.0)).expect("GPU")
}

/// A picture of each page, with something done on it, in the dark scheme.
fn snapshots(dir: PathBuf) {
    std::fs::create_dir_all(&dir).expect("create snapshot dir");
    let files = std::env::temp_dir().join(format!("frp-tour-{}", std::process::id()));
    std::fs::create_dir_all(&files).expect("create settings dir");
    let mut desktop = Desktop::load();
    desktop.appearance.scheme = neo_desktop::SchemePref::Dark;
    let mut h = harness(Tour { desktop, desktop_file: files.join("neo.toml"), own_file: files.join("neo-frp-tour.toml") });
    let step = |h: &mut neo::testing::ReactiveHarness<Tour>, secs: f64| {
        let _ = h.frame(Duration::from_secs_f64(secs), 1.0);
    };
    let script: [&[Msg]; 6] = [
        &[Msg::Tap("Red"), Msg::Tap("Blue"), Msg::Tap("Blue"), Msg::Tap("Green")],
        &[Msg::Inc, Msg::Inc, Msg::Inc, Msg::Inc, Msg::Inc, Msg::Inc, Msg::Inc],
        &[Msg::Target(0.9), Msg::Wave(true)],
        &[Msg::Toggle],
        &[Msg::Ping, Msg::Ping, Msg::Ping, Msg::Say("hello from the shell".into())],
        &[Msg::Draft("Good evening".into()), Msg::Save],
    ];
    for (i, msgs) in script.iter().enumerate() {
        h.app_mut().send(Msg::Page(i));
        for m in msgs.iter() {
            h.app_mut().send(m.clone());
            step(&mut h, 0.37);
        }
        step(&mut h, 0.4);
        // Let the settings poll see the saved file.
        if i == 5 {
            for _ in 0..4 {
                step(&mut h, 0.5);
            }
        }
        let path = dir.join(format!("tour-{}.png", i + 1));
        h.save_png(&path, 1.0).expect("write png");
        println!("wrote {}", path.display());
    }
    let _ = std::fs::remove_dir_all(files);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tour(dir: &std::path::Path) -> Tour {
        Tour { desktop: Desktop::load(), desktop_file: dir.join("neo.toml"), own_file: dir.join("neo-frp-tour.toml") }
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("frp-tour-test-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_the_page_on_screen_draws_frames() {
        let dir = temp("frames");
        let mut h = harness(tour(&dir));
        // A running wave on the time page asks for frames…
        h.app_mut().send(Msg::Page(2));
        h.app_mut().send(Msg::Wave(true));
        let _ = h.frame(Duration::from_millis(16), 1.0);
        assert!(h.wants_frame());
        // …but on another page it is not followed, so nothing moves.
        h.app_mut().send(Msg::Page(1));
        let _ = h.frame(Duration::from_millis(16), 1.0);
        let _ = h.frame(Duration::from_millis(16), 1.0);
        assert!(!h.wants_frame());
        assert_eq!(h.app().handle().page.sample(), 1);
    }

    #[test]
    fn the_count_is_a_fold_of_the_presses() {
        let dir = temp("fold");
        let mut h = harness(tour(&dir));
        for m in [Msg::Inc, Msg::Inc, Msg::Inc, Msg::Dec] {
            h.app_mut().send(m);
        }
        assert_eq!(h.app().handle().count.sample(), 2);
        h.app_mut().send(Msg::Zero);
        assert_eq!(h.app().handle().count.sample(), 0);
    }

    #[test]
    fn a_saved_greeting_comes_back_through_the_file_and_its_rules() {
        let dir = temp("settings");
        std::fs::write(dir.join("neo-frp-tour.toml"), "[[rule]]\nwhen = { page = \"1\" }\nset = { greeting = \"Welcome\" }\n").unwrap();
        let mut h = harness(tour(&dir));
        let greeting = |h: &neo::testing::ReactiveHarness<Tour>| h.app().handle().greeting.sample();
        assert_eq!(greeting(&h), "Welcome");
        h.app_mut().send(Msg::Page(5));
        assert_eq!(greeting(&h), "");
        h.app_mut().send(Msg::Draft("Hi".into()));
        h.app_mut().send(Msg::Save);
        // Not yet: the file has changed, and is read at the next poll.
        assert_eq!(greeting(&h), "");
        for _ in 0..3 {
            let _ = h.frame(Duration::from_millis(500), 1.0);
        }
        assert_eq!(greeting(&h), "Hi");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pings_are_said_to_have_happened() {
        let dir = temp("pings");
        let mut h = harness(tour(&dir));
        let (tx, rx) = std::sync::mpsc::channel();
        h.app().handle().shared.control.with(|c| c.watch(tx));
        h.app_mut().send(Msg::Ping);
        h.app_mut().send(Msg::Ping);
        let said: Vec<_> = rx.try_iter().collect();
        assert!(said.iter().any(|e| e.contains("\"number\":2")), "{said:?}");
    }
}
