use std::time::Duration;

pub mod cargo;
pub mod case;
pub mod process;
pub mod why3find_proof;
pub mod yansi;

// Excerpt from cargo.
pub fn elapsed(duration: Duration) -> String {
    let secs = duration.as_secs();

    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}.{:02}s", secs, duration.subsec_nanos() / 10_000_000)
    }
}
