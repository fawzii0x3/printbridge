mod engine;
mod mock;

#[cfg(unix)]
mod cups;
// Also built for tests elsewhere, so its platform-neutral helpers are
// covered on every CI runner.
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code, unused_imports))]
mod windows;

pub use engine::*;
pub use mock::*;
