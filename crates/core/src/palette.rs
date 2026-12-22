pub fn luminance(rgb: [u8; 3]) -> f32 {
    let [r, g, b] = rgb.map(|c| {
        let x = c as f32 / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Up to 32×32 ARGB samples. Return the dominant tint and light/dark theme accents.
pub fn cover_palette(pixels: impl IntoIterator<Item = u32>) -> Option<[u32; 3]> {
    let mut hues = [[0u32; 4]; 12];
    for pixel in pixels.into_iter().take(1024) {
        let [alpha, r, g, b] = pixel.to_be_bytes();
        let max = r.max(g).max(b);
        let chroma = max - r.min(g).min(b);
        if alpha < 128 || chroma < 20 {
            continue;
        }
        let (offset, x, y) = if max == r {
            (0., g, b)
        } else if max == g {
            (4., b, r)
        } else {
            (8., r, g)
        };
        let hue = offset + 2. * (x as f32 - y as f32) / chroma as f32;
        let bucket = &mut hues[hue.round().rem_euclid(12.) as usize];
        for (sum, value) in bucket.iter_mut().zip([1, r, g, b]) {
            *sum += u32::from(value) * u32::from(chroma);
        }
    }
    let [weight, r, g, b] = hues.into_iter().max_by_key(|h| h[0])?;
    if weight == 0 {
        return None;
    }
    let rgb = [r, g, b].map(|sum| (sum / weight) as u8);
    let mut light = rgb;
    let mut dark = rgb;
    while luminance(light) > 0.105 {
        light = light.map(|c| (c as u16 * 9 / 10) as u8);
    }
    while luminance(dark) < 0.46 {
        dark = if dark.iter().all(|&c| c < 232) {
            dark.map(|c| c + c.div_ceil(10))
        } else {
            dark.map(|c| c + (255 - c).div_ceil(10))
        };
    }
    Some([rgb, light, dark].map(|[r, g, b]| u32::from_be_bytes([255, r, g, b])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_transparent_and_neutral_pixels_and_keep_the_dominant_hue() {
        assert_eq!(cover_palette([0x00123456, 0xff878788]), None);
        let red = 0xffee1010;
        let [tint, light, dark] = cover_palette([red, red, 0xff00eeee, 0x00123456]).unwrap();
        assert_eq!(tint, red);
        let rgb = |color: u32| {
            let [_, r, g, b] = color.to_be_bytes();
            [r, g, b]
        };
        assert!(luminance(rgb(light)) <= 0.105);
        assert!(luminance(rgb(dark)) >= 0.46);
        assert!((luminance(rgb(dark)) + 0.05) / (luminance([0x16, 0x42, 0x3c]) + 0.05) >= 4.5);
        assert!((luminance([0xcd, 0xeb, 0xe6]) + 0.05) / (luminance(rgb(light)) + 0.05) >= 4.5);
    }
}
