use super::Color;

/// Light and dark relief edges for an sRGB pixel (0xRRGGBB). GNU's
/// `pgtk_compute_lighter_color` expands each byte to 16 bits before shading.
/// Multipliers 6/5 and 3/5 are the raised and sunken edge factors.
#[must_use]
pub fn relief_pixels(pixel: u32) -> (u32, u32) {
    let [_, red, green, blue] = pixel.to_be_bytes();
    let channels = [red, green, blue].map(|c| u64::from(c) * 257);
    let [red, green, blue] = channels;
    let brightness = (2 * red + 3 * green + blue) / 6;
    let dimness = 48_000_u64.saturating_sub(brightness);
    let shade = |fifths: u64, delta: u64| {
        let shift = delta * dimness * fifths / (48_000 * 2 * 5);
        let adjusted = pack(channels.map(|channel| {
            let scaled = (channel * fifths / 5).min(0xffff);
            if fifths < 5 { scaled.saturating_sub(shift) } else { scaled + shift }
        }));
        if adjusted == pixel { pack(channels.map(|c| c + delta)) } else { adjusted }
    };
    (shade(6, 0x8000), shade(3, 0x4000))
}

fn pack(channels: [u64; 3]) -> u32 {
    let [r, g, b] = channels.map(|c| u8::try_from(c >> 8).unwrap_or(u8::MAX));
    u32::from_be_bytes([0, r, g, b])
}

impl Color {
    /// Light and dark relief colors, retaining the original opacity.
    pub fn relief(self) -> (Self, Self) {
        let [r, g, b] = [self.r, self.g, self.b].map(Self::linear_component_to_srgb_u8);
        let (light, dark) = relief_pixels(u32::from_be_bytes([0, r, g, b]));
        let edge = |pixel| Self { a: self.a, ..Self::from_pixel(pixel) };
        (edge(light), edge(dark))
    }
}
