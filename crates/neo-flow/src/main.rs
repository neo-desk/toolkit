//! `neo-flow`: runs the flows that are enabled, in the background, and
//! answers `neo flow …` on its socket (prefix `flow`), as an app answers
//! `neo run`.
//!
//!     neo-flow            run until stopped (started at login)
//!     neo-flow --check F  read a template and say what is wrong in it
//!     neo-flow secret set NAME | forget NAME
//!                         keep a key in the keychain (read from standard input), or forget it

fn main() {
    neo_flow::daemon::main(std::env::args().skip(1).collect());
}
