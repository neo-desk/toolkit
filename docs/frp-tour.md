# A tour of a Neo app in FRP: the stopwatch

This walks through [`crates/neo-desktop/examples/stopwatch.rs`](../crates/neo-desktop/examples/stopwatch.rs), a stopwatch with laps: about 200 lines of code, plus comments and tests. It is small, but it uses each part a real Neo app uses: events in, state, a value that moves with time, events out, a setting from the settings file, commands and keys.

```sh
cargo run -p neo-desktop --example stopwatch
cargo test -p neo-desktop --example stopwatch
```

Space starts and stops it, L keeps a lap, Escape resets it.

For the same ideas one at a time, with each one live beside its explanation, run the interactive tour, which is itself a Neo app:

```sh
cargo run -p neo-desktop --example frp-tour
```

Its six pages cover events, state as a fold, behaviors that move with time, `switch`, events out and commands, and settings as behaviors. A counter at the bottom left shows how many frames were drawn in the last second, so you can watch drawing stop when nothing moves.

![The stopwatch, running, with three laps](frp-tour/stopwatch-dark.png)

## The idea in two types

Neo apps follow Conal Elliott's functional reactive programming, as Armature's `armature-frp` crate implements it.

- An **`Event<T>`** is something that happens at moments: a button pressed, a timer firing, a command run from the `neo` command line. Think of it as a list of `(time, value)` pairs.
- A **`Behavior<T>`** is a value at every moment: the time on the watch, the theme, the view. Think of it as a function from time to `T`.

An app is a network of these, **built once** when it starts. `Reactive::build` is called one time; nothing in it runs again when a button is pressed. What it builds is a set of pipes that the presses flow through. Armature then samples the outputs (the view, the title) whenever one of them has changed, and draws a frame every display refresh only while something on screen is a function of time.

Compare the Elm architecture neo used before: there, `update` ran on every message and changed state in place, and `view` was called again after it. Here the same two jobs are a fold and a map, wired up once.

## 1. Events in

```rust
let stamped: Event<(Msg, f64)> = io.ui.snapshot(&io.time, |m, t| (m, t));
```

`io` is the app's `Inputs`. `io.ui` is every message the app's widgets, keys and commands send, as one event. `io.time` is time itself, a behavior.

`snapshot` takes each occurrence of an event and reads a behavior at that moment, so `stamped` is each message paired with the time it happened. The stopwatch needs that time to know when it was started and stopped.

## 2. State is a fold

```rust
let watch: Behavior<Watch> = stamped.fold(self.watch, |w, (m, t)| w.step(&m, t));
```

`fold` turns an event into a behavior: it starts at `self.watch` and, at each occurrence, becomes `step` of what it was. `Watch::step` is an ordinary function of values. It reads no clock and changes nothing in place, so it is easy to test and to reason about.

```rust
struct Watch {
    since: Option<f64>, // when it was last started, while it runs
    banked: f64,        // seconds counted before that
    laps: Vec<f64>,
}
```

`watch` only changes when something happens. It is a *step* behavior: flat between events.

## 3. A value over continuous time

The time on the watch is not a step behavior. While the watch runs it moves every instant. So it is worked out from `watch` and `io.time`:

```rust
let elapsed: Behavior<f64> = watch
    .map(move |w| match w.since {
        Some(_) => time.map(move |t| w.at(t)),
        None => Behavior::constant(w.banked),
    })
    .switch();
```

`watch.map(...)` gives a behavior *of behaviors*: while running, a function of time; while stopped, a constant. `switch` follows whichever one `watch` currently holds.

That choice is what keeps a stopped watch idle. A behavior knows whether it is *moving*. `io.time` always is, a constant never is, so while the watch is stopped nothing on screen depends on time and Armature draws no frames at all. The first test checks exactly that with `assert!(!h.wants_frame())`.

## 4. Events out

```rust
let laps = stamped.filter(|(m, _)| matches!(m, Msg::Lap)).gate(&watch.map(|w| w.running()));
let laps = laps.snapshot(&watch, |(_, t), w| (w.laps.len() + 1, w.at(t)));
shared.emit(&laps, "lap", |(number, seconds)| json!({ "number": number, "seconds": seconds }));
```

- `filter` keeps only the Lap messages.
- `gate` lets them through only while a `Behavior<bool>` is true, so a lap pressed while stopped is dropped.
- `snapshot` reads `watch` as it was **just before** the press. Every node in one transaction sees the values from before it, so `w.laps.len() + 1` is the number of the lap being kept now.
- `shared.emit` says the event happened to the outside world: `neo watch stopwatch lap` prints it, and a hook in the settings file can run a command on it.

```sh
$ neo watch stopwatch lap
{"event":"stopwatch.lap","fields":{"number":3,"seconds":16.775484258}}
```

## 5. A setting is a behavior too

```rust
let live = Live::new("neo-stopwatch", &shared.poll);
let known = watch.map(|w| Known::new().with("state", if w.running() { "running" } else { "stopped" }));
let decimals = live.setting("decimals", &known).map(|v| v.and_then(|v| v.as_u64()).unwrap_or(2).min(3) as usize);
```

`Live` reads `apps/neo-stopwatch.toml` and reads it again when the file changes, so `decimals` changes on screen as soon as the file is saved. `known` is what the app says is true now; `[[rule]]`s in the file are matched against it. With this file:

```toml
decimals = 3

[[rule]]
when = { state = "running" }
set = { decimals = 1 }
```

the watch shows tenths while it runs and thousandths once stopped. Nothing in the app special-cases that: `known` is a behavior of `watch`, the setting is a behavior of `known` and the file, and the view is a behavior of the setting.

![The same rule: tenths while running, thousandths when stopped](frp-tour/settings-rule.png)

## 6. The view

```rust
let content = watch.zip(&elapsed, |w, e| (w, e)).zip(&decimals, |(w, e), d| view(&w, e, d));
```

`zip` combines behaviors. `view` is a plain function from values to widgets, as in any Neo app. Because `content` depends on `elapsed`, it is redrawn each frame while the watch runs, and not at all while it is stopped. The title is built the same way.

## 7. What every Neo app shares

```rust
let shared = Shared::with(&io, self.desktop, commands(), desktop_msgs);
...
out.on_key = shared.on_key(|k| match &k.key { Key::Space => Some(Msg::Toggle), ... });
shared.dress(&mut out, &io, Msg::Desktop);
```

`Shared` wires in the desktop's look, the Settings panel and the app's `Commands`. The commands are named so that keys in the settings file, hooks and the command line can run them:

```sh
$ neo list commands stopwatch
stopwatch.toggle    Starts the stopwatch, or stops it.
stopwatch.lap       Keeps the time so far as a lap.
stopwatch.reset     Stops the stopwatch and forgets the time and the laps.
$ neo run stopwatch.toggle
```

A command arrives in `io.ui` like a button press, so steps 1 to 6 handle it with no extra code.

## Testing

`neo::testing::reactive` runs the app headlessly on the GPU. `h.app_mut().send(msg)` sends a message, `h.frame(duration, 1.0)` moves time on by a frame, and `h.app().handle()` is whatever `build` handed back (here the `watch` and `elapsed` behaviors), which a test samples directly:

```rust
h.app_mut().send(Msg::Toggle);
let _ = h.frame(Duration::from_secs(2), 1.0);
assert!((elapsed(&h) - 2.0).abs() < 0.05);
```

`--snapshot DIR` writes the pictures above.

## Where to go next

- `crates/neo/examples/counter.rs`: the smallest reactive app, with no desktop parts.
- The Calculator (`neo-desk/calculator`): the same pattern at full size, with history and a scientific keypad.
- `armature-frp`'s docs, for the rest of the combinators: `hold`, `merge`, `delay`, `every`, `every_while`, `approach` (ease toward a value), `integral`, and `Mut` for state that is too large to copy on each step.
