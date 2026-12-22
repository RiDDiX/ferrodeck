use std::time::{Duration, Instant};

use ferrodeck_desktop::PlayerWindow;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Timer, TimerMode};

fn check_frame(ui: &PlayerWindow, width: u32, height: u32, scale: f32) {
    let window = ui.window();
    let frame = window.take_snapshot().unwrap();
    let (w, h) = (frame.width(), frame.height());
    let name = format!(
        "target/rendering/{}-{}x{}.png",
        (scale * 100.) as u32,
        width,
        height
    );
    image::save_buffer(&name, frame.as_bytes(), w, h, image::ColorType::Rgba8).unwrap();
    println!("{name} ({w} × {h})");

    let px = |value: u32| (value as f32 * scale).round() as usize;
    let pixel = |x, y| frame.as_slice()[y * w as usize + x];
    let (x, y) = if width == 640 {
        (320, height - 26)
    } else if height == 480 {
        (106, height - 26)
    } else {
        (64, height - 24)
    };
    let play = pixel(px(x), px(y));
    assert_eq!([play.r, play.g, play.b], [6, 33, 29], "Missing play icon");
    ui.set_playing(true);
    let paused = window.take_snapshot().unwrap();
    ui.set_playing(false);
    for dx in [-5, 0, 5] {
        let p = paused.as_slice()[px(y) * w as usize + px((x as i32 + dx) as u32)];
        assert_eq!(p.g > 100, dx == 0, "Pause bars at {width} x {height}");
    }
    if width == 640 {
        // Every pixel column between the axes must contain the curve accent.
        for x in px(50)..px(626) {
            assert!(
                (px(116)..px(196)).any(|y| {
                    let p = pixel(x, y);
                    p.g.saturating_sub(p.r) > 58
                }),
                "Gap in EQ curve at x={x}"
            );
        }
        ui.invoke_preset(0);
        let neutral = window.take_snapshot().unwrap();
        for x in px(50)..px(626) {
            assert!(
                (px(154)..=px(158)).any(|y| {
                    let p = neutral.as_slice()[y * w as usize + x];
                    p.g.saturating_sub(p.r) > 58
                }),
                "Zero line at x={x}"
            );
        }
        ui.invoke_preset(1);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scale: f32 = std::env::var("SLINT_SCALE_FACTOR")?.parse()?;
    std::fs::create_dir_all("target/rendering")?;
    // Neither depend on nor change the settings of an installed copy.
    let data = std::env::temp_dir().join(format!("ferrodeck-render-{}", std::process::id()));
    let ui = ferrodeck_desktop::create_ui_in(data.clone(), data.join("cache"))?;
    ui.invoke_preset(1);
    let mut cases = [
        (Key::F1, 640, 480),
        (Key::F2, 360, 480),
        (Key::F3, 480, 144),
        (Key::F4, 360, 128),
        (Key::F5, 300, 112),
    ]
    .into_iter();
    let mut pending = None;
    let timer = Timer::default();
    let handle = ui.clone_strong();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let window = handle.window();
        if let Some((width, height, deadline)) = pending {
            let expected = LogicalSize::new(width as f32, height as f32).to_physical(scale);
            if window.size() != expected && Instant::now() < deadline {
                return;
            }
            assert_eq!(window.scale_factor(), scale);
            assert_eq!(window.size(), expected);
            check_frame(&handle, width, height, scale);
        }
        if let Some((key, width, height)) = cases.next() {
            window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
            pending = Some((width, height, Instant::now() + Duration::from_secs(5)));
        } else {
            slint::quit_event_loop().unwrap();
        }
    });
    ui.run()?;
    let _ = std::fs::remove_dir_all(data);
    Ok(())
}
