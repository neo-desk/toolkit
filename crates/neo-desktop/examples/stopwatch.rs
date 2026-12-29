//! A stopwatch: a short tour of building a Neo app with FRP.
//!
//!     cargo run -p neo-desktop --example stopwatch
//!     cargo run -p neo-desktop --example stopwatch -- --snapshot target/snapshots
//!
//! `docs/frp-tour.md` walks through this file step by step. In short, a
//! reactive app is a network built once, when it starts:
//!
//! - an [`Event`] is something that happens at moments (a button pressed),
//! - a [`Behavior`] is a value at every moment (the time on the watch),
//! - the app turns its input events into behaviors, and hands back the
//!   view and title as behaviors. Armature draws them when they change.
//!
//! Space starts and stops the watch, L keeps a lap, Escape resets it. The
//! same three can be run by name: `neo run stopwatch.toggle`.

use neo::frp::{Behavior, Event};
use neo::prelude::*;
use neo::{Inputs, Key, KeyEvent, Outputs, Reactive, Size};
use neo_desktop::control::{Commands, Effect, Reply};
use neo_desktop::live::{Known, KnownExt, Live};
use neo_desktop::reactive::Shared;
use neo_desktop::{Desktop, DesktopMsg};
use serde_json::json;

/// Everything the app's buttons, keys and commands can say.
#[derive(Clone, Debug)]
enum Msg {
    Toggle,
    Lap,
    Reset,
    /// `stopwatch.time`, answered through its reply.
    Time(Reply),
    /// The Settings entry and panel every Neo app has.
    Desktop(DesktopMsg),
}

/// What the stopwatch can be asked to do by name: from a key in its
/// settings file, a hook, or `neo run stopwatch.…`. And what it says
/// happened, for `neo watch` and hooks.
fn commands() -> Commands<Msg> {
    Commands::new("neo-stopwatch", "stopwatch")
        .add("toggle", "Starts the stopwatch, or stops it.", || Msg::Toggle)
        .effect(Effect::Change)
        .add("lap", "Keeps the time so far as a lap.", || Msg::Lap)
        .effect(Effect::Change)
        .add("reset", "Stops the stopwatch and forgets the time and the laps.", || Msg::Reset)
        .effect(Effect::Change)
        // A query: `neo run stopwatch.time` prints its answer.
        .query("time", "", "{seconds: number, running: bool, laps: list number}", "The time on the watch now, whether it runs, and its laps.", |_, reply| Ok(Msg::Time(reply)))
        .effect(Effect::Read)
        .event("lap", "number: integer, seconds: number", "A lap was kept.")
        .desktop(Msg::Desktop)
}

/// The watch as it stands between one event and the next. It changes only
/// when something happens, so it is a step behavior: a fold of the events.
/// What moves on its own, the time shown, is worked out from it in
/// [`Watch::at`].
#[derive(Clone, Debug, Default, PartialEq)]
struct Watch {
    /// When it was last started, while it runs.
    since: Option<f64>,
    /// Seconds counted before that.
    banked: f64,
    /// Each lap's time, the first first.
    laps: Vec<f64>,
}

impl Watch {
    fn running(&self) -> bool {
        self.since.is_some()
    }

    /// The time on the watch at `t`, in seconds since the app started.
    fn at(&self, t: f64) -> f64 {
        self.banked + self.since.map_or(0.0, |since| t - since)
    }

    /// The watch after `msg`, which happened at `t`. A plain function of
    /// values: no time is read and nothing is changed in place.
    fn step(&self, msg: &Msg, t: f64) -> Watch {
        let mut w = self.clone();
        match msg {
            Msg::Toggle => match w.since.take() {
                Some(since) => w.banked += t - since,
                None => w.since = Some(t),
            },
            Msg::Lap if w.running() => w.laps.push(w.at(t)),
            Msg::Reset => w = Watch::default(),
            Msg::Lap | Msg::Time(_) | Msg::Desktop(_) => {}
        }
        w
    }
}

/// The stopwatch, as it starts: the desktop it is shown on (its look and
/// the Settings panel) and the time already on it, which tests and
/// snapshots set.
struct Stopwatch {
    desktop: Desktop,
    watch: Watch,
}

/// What a running stopwatch hands back, for tests to look at.
#[cfg_attr(not(test), allow(dead_code))]
struct Running {
    watch: Behavior<Watch>,
    elapsed: Behavior<f64>,
    shared: Shared<Msg>,
}

impl Reactive for Stopwatch {
    type Message = Msg;
    type Handle = Running;

    /// Called once. Nothing in here runs again when a button is pressed:
    /// what it builds is a network that the presses flow through.
    fn build(self, io: Inputs<Msg>) -> (Outputs<Msg>, Running) {
        // What every Neo app shares: the desktop's look and Settings panel,
        // and the commands, keys and hooks of its settings files.
        let desktop_msgs = io.ui.filter_map(|m| if let Msg::Desktop(d) = m { Some(d) } else { None });
        let shared = Shared::with(&io, self.desktop, commands(), desktop_msgs);

        // 1. Events in. `io.ui` is every message a button, key or command
        //    sends. `snapshot` pairs each with the time it happened.
        let stamped: Event<(Msg, f64)> = io.ui.snapshot(&io.time, |m, t| (m, t));

        // 2. State: a fold of those events. `watch` is a behavior that
        //    holds `Watch::default()` until the first message, then each
        //    message's `step` from just after it.
        let watch: Behavior<Watch> = stamped.fold(self.watch, |w, (m, t)| w.step(&m, t));

        // 3. A value over continuous time. While the watch runs, the time
        //    shown is a function of `io.time`; while it is stopped, it is a
        //    constant. `switch` follows whichever of the two `watch` picks.
        //    A constant is not moving, so a stopped watch draws no frames:
        //    Armature draws again only while something shown depends on time.
        let time = io.time.clone();
        let elapsed: Behavior<f64> = watch
            .map(move |w| match w.since {
                Some(_) => time.map(move |t| w.at(t)),
                None => Behavior::constant(w.banked),
            })
            .switch();

        // 4. Events out. A lap, while running, said to `neo watch` and to
        //    hooks. `gate` drops laps pressed while stopped; `snapshot`
        //    reads `watch` as it was just before the press, so the new lap
        //    is the one after the laps already kept.
        let laps = stamped.filter(|(m, _)| matches!(m, Msg::Lap)).gate(&watch.map(|w| w.running()));
        let laps = laps.snapshot(&watch, |(_, t), w| (w.laps.len() + 1, w.at(t)));
        shared.emit(&laps, "lap", |(number, seconds)| json!({ "number": number, "seconds": seconds }));

        // 4b. A query answered: `stopwatch.time` asks what the watch says,
        //     and is answered with the watch and the time as they stand.
        let asked = io.ui.filter_map(|m| if let Msg::Time(r) = m { Some(r) } else { None });
        let now = watch.zip(&elapsed, |w, e| (w, e));
        shared.answer(&asked, &now, |(w, e)| json!({ "seconds": e, "running": w.running(), "laps": w.laps }));

        // 5. A setting, as a behavior. `decimals` is read from
        //    `apps/neo-stopwatch.toml` and read again when the file changes.
        //    Rules in that file are matched against what the app says is
        //    true now (`state` here), so a rule can show fewer decimals
        //    while the watch runs:
        //
        //        decimals = 2
        //        [[rule]]
        //        when = { state = "running" }
        //        set = { decimals = 1 }
        let live = Live::new("neo-stopwatch", &shared.poll);
        let known = watch.map(|w| Known::new().with("state", if w.running() { "running" } else { "stopped" }));
        let decimals = live.setting("decimals", &known).map(|v| v.and_then(|v| v.as_u64()).unwrap_or(2).min(3) as usize);

        // 6. The view: a behavior of the behaviors above. It changes when
        //    any of them does, and only then.
        let content = watch.zip(&elapsed, |w, e| (w, e)).zip(&decimals, |(w, e), d| view(&w, e, d));
        let mut out = Outputs::new(shared.with_settings(&content, "Stopwatch Settings", Msg::Desktop));
        out.title = elapsed.zip(&decimals, |e, d| format!("{} — Stopwatch", clock(e, d.min(1))));
        out.window = WindowSettings { size: Size::new(420.0, 520.0), min_size: Some(Size::new(320.0, 400.0)), app_id: Some("org.neo.Stopwatch".into()), ..Default::default() };

        // Keys no widget took: the settings file's bindings first, then ours.
        out.on_key = shared.on_key(|k: &KeyEvent| match &k.key {
            Key::Space => Some(Msg::Toggle),
            Key::Escape => Some(Msg::Reset),
            Key::Character(c) if c == "l" => Some(Msg::Lap),
            _ => None,
        });
        shared.dress(&mut out, &io, Msg::Desktop);
        (out, Running { watch, elapsed, shared })
    }
}

/// `seconds` as `m:ss.dd`, with `decimals` digits after the point.
fn clock(seconds: f64, decimals: usize) -> String {
    let scale = 10f64.powi(decimals as i32);
    // Cut, not rounded, as a stopwatch does; the small nudge keeps 11.87
    // from showing as 11.86 when the subtraction lands just under it.
    let whole = (seconds.max(0.0) * scale + 1e-6).floor() / scale;
    let minutes = (whole / 60.0).floor();
    let rest = whole - minutes * 60.0;
    let width = if decimals > 0 { decimals + 3 } else { 2 };
    format!("{minutes}:{rest:0width$.decimals$}")
}

/// What the window shows for the watch at one moment: plain widgets from
/// plain values, as in any Neo app.
fn view(w: &Watch, elapsed: f64, decimals: usize) -> Element<Msg> {
    let face = column()
        .spacing(10.0)
        .width(Length::Fill)
        .push(text(clock(elapsed, decimals)).mono().role(TextRole::Display).align(Align::Center).width(Length::Fill))
        // Round the minute: a bar that fills each 60 seconds.
        .push(progress_bar(((elapsed % 60.0) / 60.0) as f32).width(Length::Fill));

    let start = button(if w.running() { "Stop" } else { "Start" }).kind(ButtonKind::Accent).on_press(Msg::Toggle).width(Length::Fill);
    let lap = button("Lap").on_press_maybe(w.running().then_some(Msg::Lap)).width(Length::Fill);
    let reset = button("Reset").on_press_maybe((w.running() || elapsed > 0.0).then_some(Msg::Reset)).width(Length::Fill);
    let buttons = row().spacing(10.0).width(Length::Fill).push(reset).push(lap).push(start);

    let mut laps = column().spacing(2.0).width(Length::Fill);
    if w.laps.is_empty() {
        laps = laps.push(text("Laps you keep appear here.").role(TextRole::Caption).tone(Tone::Muted));
    }
    // The newest lap first, with how long it took on its own.
    for (i, at) in w.laps.iter().enumerate().rev() {
        let split = at - if i == 0 { 0.0 } else { w.laps[i - 1] };
        laps = laps.push(
            row()
                .width(Length::Fill)
                .padding([6.0, 4.0])
                .push(text(format!("Lap {}", i + 1)).tone(Tone::Muted))
                .push(Space::fill_x())
                .push(text(format!("+{}", clock(split, decimals))).mono().role(TextRole::Caption).tone(Tone::Muted))
                .push(Space::new(16.0, 0.0))
                .push(text(clock(*at, decimals)).mono().role(TextRole::Strong)),
        );
    }

    container(
        column().spacing(18.0).width(Length::Fill).height(Length::Fill).push(face).push(buttons).push(text("Laps").role(TextRole::Label).tone(Tone::Muted)).push(scrollable(laps).height(Length::Fill)),
    )
    .surface(Surface::Card)
    .padding(20.0)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--snapshot") {
        snapshots(std::path::PathBuf::from(args.get(i + 1).cloned().unwrap_or_else(|| "target/snapshots".into())));
        return;
    }
    if let Err(e) = neo::run_reactive(Stopwatch { desktop: Desktop::load(), watch: Watch::default() }) {
        eprintln!("stopwatch: {e}");
        std::process::exit(1);
    }
}

fn harness(desktop: Desktop) -> neo::testing::ReactiveHarness<Stopwatch> {
    neo::testing::reactive(Stopwatch { desktop, watch: Watch::default() }, Size::new(420.0, 520.0)).expect("GPU")
}

/// Pictures of the stopwatch running with laps kept, in light and dark.
fn snapshots(dir: std::path::PathBuf) {
    use std::time::Duration;
    std::fs::create_dir_all(&dir).expect("create snapshot dir");
    for (name, scheme) in [("stopwatch-light", neo_desktop::SchemePref::Light), ("stopwatch-dark", neo_desktop::SchemePref::Dark)] {
        let mut desktop = Desktop::load();
        desktop.appearance.scheme = scheme;
        let mut h = harness(desktop);
        h.app_mut().send(Msg::Toggle);
        for lap in [12.34, 11.87, 13.05] {
            let _ = h.frame(Duration::from_secs_f64(lap), 1.0);
            h.app_mut().send(Msg::Lap);
        }
        let _ = h.frame(Duration::from_secs_f64(4.6), 1.0);
        let path = dir.join(format!("{name}.png"));
        h.save_png(&path, 1.0).expect("write png");
        println!("wrote {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_time_shown_is_a_function_of_time_while_running() {
        let mut h = harness(Desktop::load());
        let elapsed = |h: &neo::testing::ReactiveHarness<Stopwatch>| h.app().handle().elapsed.sample();
        assert_eq!(elapsed(&h), 0.0);
        h.app_mut().send(Msg::Toggle);
        let _ = h.frame(Duration::from_secs(2), 1.0);
        assert!((elapsed(&h) - 2.0).abs() < 0.05, "{}", elapsed(&h));
        // Stopped, it holds still, and nothing on screen asks for frames.
        h.app_mut().send(Msg::Toggle);
        let held = elapsed(&h);
        let _ = h.frame(Duration::from_secs(5), 1.0);
        assert_eq!(elapsed(&h), held);
        assert!(!h.wants_frame());
        // Started again, it carries on from where it stopped.
        h.app_mut().send(Msg::Toggle);
        let _ = h.frame(Duration::from_secs(1), 1.0);
        assert!((elapsed(&h) - held - 1.0).abs() < 0.05);
    }

    #[test]
    fn laps_are_kept_only_while_running_and_said_to_have_happened() {
        let mut h = harness(Desktop::load());
        let (tx, rx) = std::sync::mpsc::channel();
        h.app().handle().shared.control.with(|c| c.watch(tx));
        h.app_mut().send(Msg::Lap);
        assert!(h.app().handle().watch.sample().laps.is_empty());
        h.app_mut().send(Msg::Toggle);
        let _ = h.frame(Duration::from_secs(3), 1.0);
        h.app_mut().send(Msg::Lap);
        assert_eq!(h.app().handle().watch.sample().laps.len(), 1);
        let said: Vec<_> = rx.try_iter().collect();
        assert!(said.iter().any(|e| e.contains("\"number\":1")), "{said:?}");
        h.app_mut().send(Msg::Reset);
        assert_eq!(h.app().handle().watch.sample(), Watch::default());
    }

    #[test]
    fn a_query_is_answered_with_the_watch_as_it_stands() {
        use neo_desktop::control::Invocation;
        let mut h = harness(Desktop::load());
        h.app_mut().send(Msg::Toggle);
        let _ = h.frame(Duration::from_secs(2), 1.0);
        h.app_mut().send(Msg::Lap);
        let (m, answer) = h.app().handle().shared.control.with(|c| c.commands().resolve_asking(&Invocation::new("stopwatch.time"))).unwrap();
        h.app_mut().send(m);
        let got = answer.unwrap().wait().unwrap();
        assert_eq!((got["running"].clone(), got["laps"].as_array().map(Vec::len)), (json!(true), Some(1)));
        assert!((got["seconds"].as_f64().unwrap() - 2.0).abs() < 0.05, "{got}");
    }

    #[test]
    fn the_clock_reads_minutes_and_seconds() {
        assert_eq!(clock(0.0, 2), "0:00.00");
        assert_eq!(clock(83.456, 2), "1:23.45");
        assert_eq!(clock(83.456, 0), "1:23");
        assert_eq!(clock(9.5, 1), "0:09.5");
    }
}
