#[cfg(not(windows))]
#[path = "gui_fallback.rs"]
mod implementation;
#[cfg(windows)]
#[path = "gui_windows.rs"]
mod implementation;

pub use implementation::run;
