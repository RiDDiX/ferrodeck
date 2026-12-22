//! Color themes. A theme names four colors, every other shade follows from them.
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use ferrodeck_core::{cover_palette, luminance};
use ferrodeck_playlists::replace_file;
use serde::Deserialize;
use slint::{Color, ComponentHandle, ModelRc, VecModel};

use crate::{PlayerWindow, Scheme, Theme, tr};

const LIMIT: u64 = 16 << 10;
const INK: Rgb = [0x06, 0x21, 0x1d];

type Rgb = [u8; 3];

#[derive(Deserialize)]
struct Source {
    name: String,
    base: String,
    panel: String,
    text: String,
    accent: String,
}

fn rgb(text: &str) -> Option<Rgb> {
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6)?;
    let value = digits.bytes().all(|b| b.is_ascii_hexdigit());
    let [_, r, g, b] = u32::from_str_radix(digits, 16)
        .ok()
        .filter(|_| value)?
        .to_be_bytes();
    Some([r, g, b])
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn mix(a: Rgb, b: Rgb, share: f32) -> Rgb {
    std::array::from_fn(|i| {
        (f32::from(a[i]) * share + f32::from(b[i]) * (1. - share)).round() as u8
    })
}

/// The quietest blend of text and panel that still reaches the contrast.
fn shade(text: Rgb, panel: Rgb, target: f32) -> Rgb {
    (30..100)
        .map(|share| mix(text, panel, share as f32 / 100.))
        .find(|&color| contrast(color, panel) >= target)
        .unwrap_or(text)
}

fn scheme(source: &Source) -> Result<Scheme, &'static str> {
    let name = source.name.trim();
    let colors = [&source.base, &source.panel, &source.text, &source.accent].map(|c| rgb(c));
    let [Some(base), Some(panel), Some(text), Some(accent)] = colors else {
        return Err("A theme needs a name and four colors like #1a2b3c.");
    };
    if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
        return Err("A theme needs a name and four colors like #1a2b3c.");
    }
    let light = luminance(base) > 0.4;
    // Cover accents are made for clearly dark or clearly light surfaces.
    let surface = |color| {
        let value = luminance(color);
        if light { value >= 0.7 } else { value <= 0.04 }
    };
    if !surface(base)
        || !surface(panel)
        || contrast(text, panel).min(contrast(text, base)) < 7.
        || contrast(accent, mix(accent, panel, 0.16)) < 4.5
    {
        return Err("The colors of this theme are too hard to read.");
    }
    let color = |[r, g, b]: Rgb| Color::from_rgb_u8(r, g, b);
    let packed = u32::from_be_bytes([255, accent[0], accent[1], accent[2]]);
    let glow = cover_palette([packed]).map_or(Color::from_rgb_u8(0xe3, 0xf5, 0xf1), |p| {
        Color::from_argb_encoded(p[2])
    });
    let white = [255; 3];
    Ok(Scheme {
        name: name.into(),
        light,
        base: color(base),
        panel: color(panel),
        hover: color(mix(text, panel, 0.07)),
        line: color(mix(text, panel, 0.11)),
        rail: color(shade(text, panel, 3.)),
        text: color(text),
        dim: color(shade(text, mix(text, panel, 0.07), 6.)),
        accent: color(accent),
        on_accent: color(if contrast(white, accent) > contrast(INK, accent) {
            white
        } else {
            INK
        }),
        glow: if light { glow } else { color(accent) },
    })
}

fn load(path: &Path) -> io::Result<(Scheme, Vec<u8>)> {
    let mut data = Vec::new();
    File::open(path)?.take(LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err(io::Error::other(
            "A theme needs a name and four colors like #1a2b3c.",
        ));
    }
    let source = serde_json::from_slice(&data)
        .map_err(|_| io::Error::other("A theme needs a name and four colors like #1a2b3c."))?;
    Ok((scheme(&source).map_err(io::Error::other)?, data))
}

/// A theme with a known name replaces the earlier one.
fn all(folder: &Path) -> Vec<Scheme> {
    let built_in: Vec<Source> = serde_json::from_str(include_str!("themes.json")).unwrap();
    let mut schemes: Vec<_> = built_in.iter().map(|s| scheme(s).unwrap()).collect();
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        })
        .collect();
    files.sort();
    for (own, _) in files.iter().take(64).filter_map(|path| load(path).ok()) {
        match schemes.iter_mut().find(|s| s.name == own.name) {
            Some(known) => *known = own,
            None => schemes.push(own),
        }
    }
    schemes
}

fn install(folder: &Path, path: &Path) -> io::Result<Scheme> {
    let (scheme, data) = load(path)?;
    let file: String = scheme
        .name
        .chars()
        .map(|c| match c.is_alphanumeric() {
            true => c.to_string(),
            false => format!("-{:x}", c as u32),
        })
        .collect();
    std::fs::create_dir_all(folder)?;
    replace_file(&folder.join(format!("theme-{file}.json")), &data)?;
    Ok(scheme)
}

pub fn bind(ui: &PlayerWindow, folder: PathBuf, saved: &str) {
    let theme = ui.global::<Theme>();
    let schemes = all(&folder);
    let current = schemes
        .iter()
        .find(|s| s.name == saved)
        .unwrap_or(&schemes[0]);
    theme.set_scheme(current.clone());
    theme.set_schemes(ModelRc::new(VecModel::from(schemes)));
    let weak = ui.as_weak();
    theme.on_import(move || {
        let Some(ui) = weak.upgrade() else { return };
        let Some(path) = rfd::FileDialog::new()
            .set_title(tr(&ui, "Import theme"))
            .add_filter("JSON", &["json"])
            .pick_file()
        else {
            return;
        };
        let theme = ui.global::<Theme>();
        match install(&folder, &path) {
            Ok(scheme) => {
                theme.set_schemes(ModelRc::new(VecModel::from(all(&folder))));
                theme.set_scheme(scheme);
            }
            Err(error) => ui.set_message(tr(&ui, &error.to_string()).into()),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(folder: &Path, file: &str, name: &str, accent: &str) -> PathBuf {
        let path = folder.join(file);
        let text = format!(
            r##"{{"name":"{name}","base":"#101010","panel":"#181818","text":"#ffffff","accent":"{accent}"}}"##
        );
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn covers_stay_readable_on_every_built_in_theme() {
        let schemes = all(Path::new("missing"));
        assert_eq!((schemes.len(), schemes[0].name.as_str()), (8, "Dark"));
        for hue in [0xffee1010, 0xff10ee10, 0xff1010ee, 0xffeeee10, 0xff906030] {
            let [_, light, dark] = cover_palette([hue]).unwrap().map(|c| {
                let [_, r, g, b] = c.to_be_bytes();
                [r, g, b]
            });
            for s in &schemes {
                let panel = [s.panel.red(), s.panel.green(), s.panel.blue()];
                let accent = if s.light { light } else { dark };
                let active = mix(accent, panel, 0.16);
                assert!(contrast(accent, active) >= 4.5, "{} {hue:x}", s.name);
            }
        }
    }

    #[test]
    fn own_themes_install_replace_and_reject_unreadable_colors() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("themes");
        let path = write(temp.path(), "a.json", "../Night", "#ffcc00");
        assert_eq!(install(&folder, &path).unwrap().name, "../Night");
        assert!(folder.join("theme--2e-2e-2fNight.json").exists());
        write(temp.path(), "a.json", "../Night", "#00ccff");
        install(&folder, &path).unwrap();
        let schemes = all(&folder);
        assert_eq!(schemes.len(), 9);
        assert_eq!(schemes[8].accent, Color::from_rgb_u8(0, 0xcc, 0xff));
        for accent in ["#202020", "yellow", "#ffcc0", "#+fcc00"] {
            let path = write(temp.path(), "b.json", "Bad", accent);
            assert!(install(&folder, &path).is_err(), "{accent}");
        }
        std::fs::write(folder.join("broken.json"), "{").unwrap();
        assert_eq!(all(&folder).len(), 9);
    }
}
