// PLATFORM: macOS and Linux placeholder for platform_windows.rs. The test plugin has no window there
// yet, so tests have no windows to hide or to handle either.

use std::time::Duration;

pub struct OffScreen;

pub fn off_screen() -> OffScreen {
    OffScreen
}

pub fn on_each_tick(_: impl FnMut() + 'static) {}

pub fn pump(how_long: Duration) {
    std::thread::sleep(how_long);
}
