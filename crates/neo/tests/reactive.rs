//! A reactive app wears Neo's look and draws exactly as the same app
//! written in the Elm architecture does.
//!
//! Needs a GPU adapter.

use neo::prelude::*;
use neo::testing::Harness as ElmHarness;
use neo::{Driver, Inputs, Key, Modifiers, Outputs, Reactive, Size};

#[derive(Clone)]
enum Msg {
    Inc,
    Dec,
}

fn view(n: i32) -> Element<Msg> {
    row().spacing(12.0).push(button("−").on_press(Msg::Dec)).push(text(n.to_string()).role(TextRole::Heading)).push(button("+").on_press(Msg::Inc)).into()
}

fn step(n: i32, m: Msg) -> i32 {
    match m {
        Msg::Inc => n + 1,
        Msg::Dec => n - 1,
    }
}

#[derive(Default)]
struct ElmCounter(i32);

impl App for ElmCounter {
    type Message = Msg;
    fn title(&self) -> String {
        format!("Counted {}", self.0)
    }
    fn update(&mut self, m: Msg) {
        self.0 = step(self.0, m);
    }
    fn view(&self) -> Element<Msg> {
        view(self.0)
    }
}

struct Counter;

impl Reactive for Counter {
    type Message = Msg;
    type Handle = ();
    fn build(self, io: Inputs<Msg>) -> (Outputs<Msg>, ()) {
        let n = io.ui.fold(0, |n, m| step(*n, m));
        let mut out = Outputs::new(n.map(view));
        out.title = n.map(|n| format!("Counted {n}"));
        neo::themed(&mut out, &neo::system_scheme(&io.scheme).map(|scheme| Theme { scheme, ..Theme::default() }));
        (out, ())
    }
}

#[test]
fn a_reactive_app_looks_and_works_as_its_elm_twin() {
    let size = Size::new(240.0, 80.0);
    let mut elm = ElmHarness::new(ElmCounter::default(), size).expect("a GPU adapter is required for these tests");
    let mut frp = armature::testing::Harness::new(Driver::new(Counter), size).unwrap();
    assert!(elm.render(1.0) == frp.render(1.0), "the same at the start");
    // Tab to the first button and press it, twice; then to the second, once.
    for h in [&mut *elm as &mut dyn Keys, &mut frp as &mut dyn Keys] {
        h.press(Key::Tab);
        h.press(Key::Space);
        h.press(Key::Space);
        h.press(Key::Tab);
        h.press(Key::Space);
    }
    assert_eq!(elm.title(), "Counted -1");
    assert_eq!(frp.title(), "Counted -1");
    assert!(elm.render(1.0) == frp.render(1.0), "the same after");
}

trait Keys {
    fn press(&mut self, key: Key);
}

impl<A: armature::App> Keys for armature::testing::Harness<A> {
    fn press(&mut self, key: Key) {
        self.key(key, Modifiers::default());
    }
}
