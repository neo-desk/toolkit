//! A counter, as a reactive app: the count is a fold over what the buttons
//! send, and the view a behavior of the count.

use neo::prelude::*;
use neo::{Inputs, Outputs, Reactive};

#[derive(Clone)]
enum Msg {
    Inc,
    Dec,
}

struct Counter;

impl Reactive for Counter {
    type Message = Msg;
    type Handle = ();

    fn build(self, io: Inputs<Msg>) -> (Outputs<Msg>, ()) {
        let n = io.ui.fold(0, |n, m| match m {
            Msg::Inc => n + 1,
            Msg::Dec => n - 1,
        });
        let view = n.map(|n| {
            row()
                .spacing(12.0)
                .push(button("−").on_press(Msg::Dec))
                .push(text(n.to_string()).role(TextRole::Heading))
                .push(button("+").on_press(Msg::Inc))
                .into()
        });
        let mut out = Outputs::new(view);
        out.title = n.map(|n| format!("Counted {n}"));
        neo::themed(&mut out, &neo::system_scheme(&io.scheme).map(|scheme| Theme { scheme, ..Theme::default() }));
        (out, ())
    }
}

fn main() -> Result<(), neo::Error> {
    neo::run_reactive(Counter)
}
