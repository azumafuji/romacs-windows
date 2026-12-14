//! Draw-list colours (sRGB, straight alpha) to shader colours (linear,
//! premultiplied). Scene targets are sRGB textures, so blending happens in
//! linear light and the hardware encodes on store.

use super::draw::Color;
use romacs_display_protocol::Color as Rgba;

pub(super) fn linear_premultiplied(color: Color, opacity: f32) -> [f32; 4] {
    let alpha = (color.a * opacity).clamp(0.0, 1.0);
    let rgb = Rgba::rgb(
        color.r.clamp(0.0, 1.0),
        color.g.clamp(0.0, 1.0),
        color.b.clamp(0.0, 1.0),
    ).srgb_to_linear();
    [rgb.r * alpha, rgb.g * alpha, rgb.b * alpha, alpha]
}

/// A target clear colour: premultiplied linear, as `wgpu::Color` wants.
pub(super) fn clear_color(color: Color) -> wgpu::Color {
    let [r, g, b, a] = linear_premultiplied(color, 1.0);
    wgpu::Color {
        r: f64::from(r),
        g: f64::from(g),
        b: f64::from(b),
        a: f64::from(a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_premultiplies_and_srgb_decodes() {
        let [r, g, b, a] = linear_premultiplied(Color::rgba(1.0, 0.5, 0.0, 1.0), 0.5);
        assert_eq!((r, b, a), (0.5, 0.0, 0.5));
        assert!((g - 0.214_041_14 * 0.5).abs() < 1e-6);
    }

    #[test]
    fn components_are_clamped() {
        let [r, g, b, a] = linear_premultiplied(Color::rgba(2.0, -1.0, 0.0, 3.0), 1.0);
        assert_eq!(Rgba::new(r, g, b, a), Rgba::rgb(1.0, 0.0, 0.0));
    }
}
