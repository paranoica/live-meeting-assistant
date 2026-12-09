pub(super) const MARKER_RGB: [u8; 3] = [255, 0, 255];
pub(super) const MARKER_TOLERANCE: u8 = 40;
pub(super) const LEAK_MIN_PIXELS: usize = 64;

pub(super) fn marker_pixels(png: &[u8], rgb: [u8; 3], tol: u8) -> anyhow::Result<usize> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)?.to_rgb8();
    let tol = i16::from(tol);
    let near = |a: u8, b: u8| (i16::from(a) - i16::from(b)).abs() <= tol;
    let n = img
        .pixels()
        .filter(|p| near(p[0], rgb[0]) && near(p[1], rgb[1]) && near(p[2], rgb[2]))
        .count();
    Ok(n)
}

pub(super) fn leaked(marker_count: usize) -> bool {
    marker_count >= LEAK_MIN_PIXELS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb(rgb));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_frame_full_of_the_marker_counts_every_pixel() {
        let n = marker_pixels(&png(10, 8, MARKER_RGB), MARKER_RGB, MARKER_TOLERANCE).unwrap();
        assert_eq!(n, 80);
        assert!(leaked(n), "a panel of marker pixels is a leak");
    }

    #[test]
    fn a_frame_without_the_marker_counts_none() {
        let n = marker_pixels(&png(32, 32, [10, 10, 10]), MARKER_RGB, MARKER_TOLERANCE).unwrap();
        assert_eq!(n, 0);
        assert!(!leaked(n), "a clean capture is not a leak");
    }

    #[test]
    fn a_near_marker_within_tolerance_still_counts_but_a_far_one_does_not() {
        let near = marker_pixels(&png(9, 9, [230, 25, 230]), MARKER_RGB, MARKER_TOLERANCE).unwrap();
        assert_eq!(near, 81, "within tolerance, compression wobble still matches");
        let far = marker_pixels(&png(9, 9, [200, 60, 200]), MARKER_RGB, MARKER_TOLERANCE).unwrap();
        assert_eq!(far, 0, "a different colour is not the marker");
    }

    #[test]
    fn a_handful_of_stray_marker_pixels_is_below_the_leak_floor() {
        assert!(!leaked(LEAK_MIN_PIXELS - 1));
        assert!(leaked(LEAK_MIN_PIXELS));
    }
}
