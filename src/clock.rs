//! One clock for both builds. `std::time` has no clock in a browser, so the web demo reads the
//! page's through `web-time`, which mirrors the same types.
pub use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
pub use std::time::{Instant, SystemTime, UNIX_EPOCH};
#[cfg(target_arch = "wasm32")]
pub use web_time::{Instant, SystemTime, UNIX_EPOCH};
