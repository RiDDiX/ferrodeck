#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use slint::ComponentHandle;

fn main() -> Result<(), slint::PlatformError> {
    let ui = ferrodeck_desktop::create_ui()?;
    let files: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|p| slint::SharedString::from(p.to_string_lossy().as_ref()))
        .collect();
    if !files.is_empty() {
        ui.invoke_files(files.as_slice().into());
    }
    ui.run()
}
