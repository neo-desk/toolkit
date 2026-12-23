//! Drive an app without a window: send input, inspect state, save screenshots.

use std::ops::{Deref, DerefMut};

use armature_render::Size;
use neo_theme::{Scheme, Theme};

use armature::{Driver, Elm};

use crate::app::{App, Themed};

/// Runs a Neo [`App`] headlessly on the GPU. Everything the framework's
/// harness offers is available here too: clicking, typing, rendering.
/// The app runs as it does in a window: through the reactive runtime, its
/// state a fold of its messages.
pub struct Harness<A: App>(armature::testing::Harness<Driver<Elm<Themed<A>>>>)
where
    A::Message: Send;

impl<A: App> Harness<A>
where
    A::Message: Send,
{
    /// Creates a harness with a window of `size` logical pixels.
    pub fn new(app: A, size: Size) -> Result<Self, String> {
        armature::testing::Harness::new(Driver::new(Elm(Themed(app))), size).map(Self)
    }

    pub fn app(&self) -> &A {
        &self.0.app().app().0
    }

    pub fn app_mut(&mut self) -> &mut A {
        &mut self.0.app_mut().app_mut().0
    }

    /// Hands the app a message, as a widget would: for a test that drives
    /// the app from outside its interface.
    pub fn send(&mut self, message: A::Message) {
        self.0.send(armature::Signal::Ui(message));
    }

    /// The theme the app chose for the current system scheme.
    pub fn theme(&self) -> Theme {
        self.0.style().get::<Theme>().copied().unwrap_or_default()
    }

    pub fn set_system_scheme(&mut self, s: Scheme) {
        self.0.set_system_scheme(match s {
            Scheme::Light => armature::Scheme::Light,
            Scheme::Dark => armature::Scheme::Dark,
        });
    }
}

impl<A: App> Deref for Harness<A>
where
    A::Message: Send,
{
    type Target = armature::testing::Harness<Driver<Elm<Themed<A>>>>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<A: App> DerefMut for Harness<A>
where
    A::Message: Send,
{
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// A reactive app run headlessly, as in a window: through its
/// [`Driver`], whose `handle()` is what the app handed back and whose
/// `send` sends it a message.
pub type ReactiveHarness<R> = armature::testing::Harness<Driver<R>>;

/// Runs a reactive app headlessly on the GPU, with a window of `size`
/// logical pixels.
pub fn reactive<R: armature::Reactive>(app: R, size: Size) -> Result<ReactiveHarness<R>, String> {
    armature::testing::Harness::new(Driver::new(app), size)
}
