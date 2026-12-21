#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use slint::ComponentHandle;

fn main() -> Result<(), slint::PlatformError> {
    let ui = ferrodeck_desktop::create_ui()?;
    ui.global::<ferrodeck_desktop::PlexLogin>().invoke_restore();
    ui.global::<ferrodeck_desktop::AccountLogin>()
        .invoke_restore(-1);
    let files: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|p| slint::SharedString::from(p.to_string_lossy().as_ref()))
        .collect();
    if files.is_empty() {
        ui.invoke_restore_queue();
    } else {
        ui.invoke_files(files.as_slice().into());
    }
    ui.run()
}
