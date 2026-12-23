//! The Neo widget gallery on an Android phone.
#![cfg(target_os = "android")]

#[path = "../../crates/neo/examples/gallery.rs"]
mod gallery;

#[unsafe(no_mangle)]
fn android_main(activity: neo::AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_tag("neo").with_max_level(log::LevelFilter::Info));
    log::info!("started");
    if let Err(e) = neo::run_in(activity, gallery::Gallery::default()) {
        log::error!("{e}");
    }
    // Android may start this library again in the same process for a new activity.
    std::process::exit(0);
}
