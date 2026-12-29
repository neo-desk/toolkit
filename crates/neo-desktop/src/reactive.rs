//! What every Neo app shares, wired into a reactive app: the desktop's
//! appearance and settings panel, read again as the files change, and the
//! commands, keys, rules and hooks of [`control`](crate::control).
//!
//! ```no_run
//! # use neo::prelude::*;
//! # use neo::{Inputs, Outputs};
//! # use neo::frp::Behavior;
//! # use neo_desktop::control::Commands;
//! # use neo_desktop::reactive::Shared;
//! # #[derive(Clone)] enum Msg { Desktop(neo_desktop::DesktopMsg) }
//! # fn build(io: Inputs<Msg>) -> Outputs<Msg> {
//! let commands = Commands::new("neo-example", "example").desktop(Msg::Desktop);
//! let shared = Shared::new(&io, commands, io.ui.filter_map(|m| match m { Msg::Desktop(d) => Some(d) }));
//! let view = shared.with_settings(&Behavior::constant(()).map(|()| text("Hello").into()), "Example Settings", Msg::Desktop);
//! let mut out = Outputs::new(view);
//! shared.dress(&mut out, &io, Msg::Desktop);
//! out
//! # }
//! ```

use std::time::Duration;

use neo::frp::{Behavior, Event, Mut};
use neo::{Element, Inputs, Outputs, Theme};
use serde_json::Value;

use crate::control::{Commands, Control, Reply};
use crate::{Desktop, DesktopMsg};

/// How often the settings files are looked at.
pub const POLL: Duration = Duration::from_millis(750);

/// The desktop and the app's control, as parts of a reactive app.
pub struct Shared<M: Clone + Send + 'static> {
    pub desktop: Mut<Desktop>,
    pub control: Mut<Control<M>>,
    /// Every [`POLL`]: when the settings files are looked at.
    pub poll: Event<()>,
}

impl<M: Clone + Send + 'static> Clone for Shared<M> {
    fn clone(&self) -> Self {
        Self { desktop: self.desktop.clone(), control: self.control.clone(), poll: self.poll.clone() }
    }
}

impl<M: Clone + Send + 'static> Shared<M> {
    /// Wires the desktop to `desktop_msgs` (the app's own messages that
    /// carry a [`DesktopMsg`]) and the control to the app's start.
    pub fn new(io: &Inputs<M>, commands: Commands<M>, desktop_msgs: Event<DesktopMsg>) -> Self {
        Self::with(io, Desktop::load(), commands, desktop_msgs)
    }

    /// The same, from a desktop of one's own, as a test or snapshot has.
    pub fn with(io: &Inputs<M>, desktop: Desktop, commands: Commands<M>, desktop_msgs: Event<DesktopMsg>) -> Self {
        let poll = Event::every(POLL);
        let desktop = Mut::new(desktop);
        desktop.on(&desktop_msgs, |d, m| {
            d.update(m);
            // The panel opening or closing changes the view, whatever the
            // look does.
            true
        });
        desktop.on(&poll, |d, ()| d.poll());
        let control = Mut::new(Control::new(commands));
        control.on(&io.started, |c, proxy| {
            c.start(proxy);
            false
        });
        control.on(&poll, |c, ()| c.poll());
        Self { desktop, control, poll }
    }

    /// The theme, for the desktop's appearance and the system's scheme.
    pub fn theme(&self, io: &Inputs<M>) -> Behavior<Theme> {
        self.desktop.map_with(&neo::system_scheme(&io.scheme), |d, s| d.theme(s))
    }

    /// `view`, with the app's settings panel over it while it is open.
    pub fn with_settings(&self, view: &Behavior<Element<M>>, heading: &str, wrap: impl Fn(DesktopMsg) -> M + Clone + 'static) -> Behavior<Element<M>> {
        let heading = heading.to_owned();
        let desktop = self.desktop.clone();
        // The panel follows the desktop, the content follows the view.
        self.desktop.map(|_| ()).zip(view, move |(), v| desktop.with(|d| d.with_settings(v, &heading, wrap.clone(), vec![])))
    }

    /// A key no widget took: the settings files' keys first, then `own`.
    pub fn on_key(&self, own: impl Fn(&neo::KeyEvent) -> Option<M> + 'static) -> Box<dyn Fn(&neo::KeyEvent) -> Option<M>> {
        let control = self.control.clone();
        Box::new(move |k| control.with(|c| c.on_key(k, None)).or_else(|| own(k)))
    }

    /// Says that `name` happened, with `fields`, at each occurrence of
    /// `event`: for `neo watch` and the hooks. Kept going as long as the app.
    pub fn emit<T: Clone + 'static>(&self, event: &Event<T>, name: &str, fields: impl Fn(T) -> Value + 'static) {
        let control = self.control.clone();
        let name = name.to_owned();
        event.listen(move |v| control.with(|c| c.emit(&name, fields(v)))).forever();
    }

    /// Answers each query in `asked` (the [`Reply`] its message holds)
    /// with what `give` makes of `value` as it stands at that moment: how a
    /// reactive app answers [`Commands::query`] commands.
    ///
    /// ```ignore
    /// let asked = io.ui.filter_map(|m| if let Msg::Time(r) = m { Some(r) } else { None });
    /// shared.answer(&asked, &elapsed, |seconds| json!(seconds));
    /// ```
    pub fn answer<T: Clone + 'static>(&self, asked: &Event<Reply>, value: &Behavior<T>, give: impl Fn(&T) -> Value + 'static) {
        asked.snapshot(value, |reply, v| (reply, v)).listen(move |(reply, v)| reply.send(give(&v))).forever();
    }

    /// Gives `out` Neo's look for the desktop's appearance, and the
    /// Settings entry every app has.
    pub fn dress(&self, out: &mut Outputs<M>, io: &Inputs<M>, wrap: impl Fn(DesktopMsg) -> M + 'static) {
        out.app_menu = self.desktop.map(move |d| d.app_menu(&wrap));
        neo::themed(out, &self.theme(io));
    }
}
