use super::*;

const EPS: f32 = 1e-6;

fn assert_close(got: f32, want: f32, tol: f32, label: &str) {
    let diff = (got - want).abs();
    assert!(
        diff <= tol,
        "{label}: got {got}, want {want} (diff {diff}, tol {tol})"
    );
}

fn assert_color_close(got: Color, want: [f32; 4], tol: f32, label: &str) {
    assert_close(got.r, want[0], tol, &format!("{label}.r"));
    assert_close(got.g, want[1], tol, &format!("{label}.g"));
    assert_close(got.b, want[2], tol, &format!("{label}.b"));
    assert_close(got.a, want[3], tol, &format!("{label}.a"));
}

/// Independent f64 sRGB-to-linear transfer for boundary probes.
#[expect(
    clippy::cast_possible_truncation,
    reason = "converting f64 reference value to f32 test input"
)]
fn srgb_to_linear_f64_as_f32(srgb: f64) -> f32 {
    let linear = if srgb <= 0.04045 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    };
    linear as f32
}

/// Independent f64 linear-to-sRGB transfer scaled to `[0.0, 255.0]`.
fn linear_to_srgb_scaled_f64(linear: f64) -> f64 {
    let srgb = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    srgb.clamp(0.0, 1.0) * 255.0
}

#[test]
fn display_ids_preserve_raw_values_without_sharing_types() {
    let frame = DisplayFrameId::new(0x1000_0001);
    let window = DisplayWindowId::new(-42);
    let image = ImageId::new(7);
    let surface = SurfaceId::new(19);
    let face = FaceId::new(23);

    assert_eq!(frame.get(), 0x1000_0001);
    assert_eq!(window.get(), -42);
    assert_eq!(image.get(), 7);
    assert_eq!(surface.get(), 19);
    assert_eq!(face.get(), 23);
    assert_eq!(format!("{frame},{window},{image},{surface},{face}"), "268435457,-42,7,19,23");
    assert_eq!(
        (
            DisplayFrameId::default().get(),
            DisplayWindowId::default().get(),
            ImageId::default().get(),
            SurfaceId::default().get(),
            FaceId::default().get(),
        ),
        (0, 0, 0, 0, 0),
    );
}

#[test]
fn image_load_token_cannot_confuse_identity_with_attempt() {
    assert!(ImageLoadAttempt::new(0).is_none());

    let image = ImageId::new(7);
    let attempt = ImageLoadAttempt::new(3).expect("nonzero attempt");
    let token = ImageLoadToken::new(image, attempt);

    assert_eq!(token.image(), image);
    assert_eq!(token.attempt(), attempt);
    assert_eq!(attempt.get(), 3);
    assert_eq!(attempt.to_string(), "3");
    assert_eq!(token.to_string(), "7@3");
}

#[test]
fn px_cells_rounded_guards_nonpositive_cells_and_scales_offsets() {
    // Rounding edge cases are covered exhaustively by `round_cells_tests`; this
    // covers `Px::cells_rounded`'s own non-positive cell guard and pixel division.
    for bad_cell in [0.0, -8.0, f32::NAN] {
        assert_eq!(
            Px(24.0).cells_rounded(Px(bad_cell)),
            Cell(0),
            "degenerate cell {bad_cell:?} must yield Cell(0)"
        );
    }
    assert_eq!(Px(12.0).cells_rounded(Px(8.0)), Cell(2));
    assert_eq!(Px(-12.0).cells_rounded(Px(8.0)), Cell(0));
}

#[test]
fn px_and_cell_units_preserve_arithmetic_display_and_wire_shape() {
    let (a, b) = (Px(12.5), Px(4.0));
    assert_eq!(a + b, Px(16.5));
    assert_eq!(a - b, Px(8.5));
    assert_eq!(b * 2.5, Px(10.0));
    assert_eq!(a.to_string(), "12.5px");

    let json = serde_json::to_string(&a).expect("Px serializes");
    assert_eq!(json, "12.5", "Px wire shape must stay a plain f32");
    assert_eq!(serde_json::from_str::<Px>(&json).expect("Px deserializes"), a);

    assert_eq!(Cell(10) + Cell(3), Cell(13));
    assert_eq!(Cell(10) - Cell(3), Cell(7));
    assert_eq!(Cell(3) - Cell(10), Cell(0), "Cell subtraction must saturate at 0");
    assert_eq!(Cell(7).to_string(), "7");
}

#[test]
fn color_constructors_and_named_constants() {
    let c = Color::new(0.1, 0.2, 0.3, 0.4);
    assert_eq!(
        [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()],
        [0.1_f32.to_bits(), 0.2_f32.to_bits(), 0.3_f32.to_bits(), 0.4_f32.to_bits()]
    );
    assert_eq!(Color::rgb(0.5, 0.6, 0.7), Color::new(0.5, 0.6, 0.7, 1.0));
    assert_eq!(Color::default(), Color::BLACK);

    let constants = [
        (Color::BLACK, Color::new(0.0, 0.0, 0.0, 1.0), "BLACK"),
        (Color::WHITE, Color::new(1.0, 1.0, 1.0, 1.0), "WHITE"),
        (Color::RED, Color::new(1.0, 0.0, 0.0, 1.0), "RED"),
        (Color::GREEN, Color::new(0.0, 1.0, 0.0, 1.0), "GREEN"),
        (Color::BLUE, Color::new(0.0, 0.0, 1.0, 1.0), "BLUE"),
        (Color::TRANSPARENT, Color::new(0.0, 0.0, 0.0, 0.0), "TRANSPARENT"),
    ];
    for (color, want, name) in constants {
        assert_eq!(color, want, "{name}");
    }
}

#[test]
fn srgb_to_linear_and_linear_to_srgb_match_transfer_anchors_and_preserve_channels() {
    // sRGB/linear pairs across both the linear toe (<= 0.04045) and power curve.
    let anchors: &[(f32, f32)] = &[
        (0.0, 0.0),
        (0.01, 0.000_773_993_8),
        (0.04045, 0.003_130_805),
        (0.04046, 0.003_131_594_5),
        (0.2, 0.033_104_766),
        (0.5, 0.214_041_14),
        (0.8, 0.603_827_36),
        (1.0, 1.0),
    ];
    for &(srgb, linear) in anchors {
        let got_lin = Color::rgb(srgb, srgb, srgb).srgb_to_linear().r;
        assert_close(got_lin, linear, EPS, &format!("srgb_to_linear({srgb})"));
        let got_srgb = Color::rgb(linear, linear, linear).linear_to_srgb().r;
        assert_close(got_srgb, srgb, EPS, &format!("linear_to_srgb({linear})"));
    }

    // Distinct RGB channels across both curve branches plus non-opaque alpha catch channel
    // swaps, copy-paste broadcasts, and alpha gamma-corruption in both directions.
    let srgb = Color::new(0.02, 0.25, 0.85, 0.37);
    let expected_linear = [0.001_547_987_6, 0.050_876_09, 0.692_071_1, 0.37];
    let linear = srgb.srgb_to_linear();
    assert_color_close(linear, expected_linear, EPS, "srgb_to_linear(distinct)");
    assert_eq!(linear.a.to_bits(), srgb.a.to_bits(), "srgb_to_linear must keep alpha exact");

    let back = linear.linear_to_srgb();
    assert_color_close(back, [0.02, 0.25, 0.85, 0.37], EPS, "linear_to_srgb(distinct)");
    assert_eq!(back.a.to_bits(), linear.a.to_bits(), "linear_to_srgb must keep alpha exact");
}

#[test]
fn srgb_transfer_pair_inverts_monotonically_across_unit_interval() {
    let (mut prev_lin, mut prev_srgb) = (-1.0_f32, -1.0_f32);
    for i in 0..=1000u16 {
        let x = f32::from(i) / 1000.0;
        let lin = Color::rgb(x, x, x).srgb_to_linear().r;
        let srgb = Color::rgb(x, x, x).linear_to_srgb().r;

        assert!((0.0..=1.0).contains(&lin), "srgb_to_linear({x})={lin} out of [0,1]");
        assert!((0.0..=1.0).contains(&srgb), "linear_to_srgb({x})={srgb} out of [0,1]");
        assert!(lin >= prev_lin, "srgb_to_linear non-monotonic at {x}: {lin} < {prev_lin}");
        assert!(srgb >= prev_srgb, "linear_to_srgb non-monotonic at {x}: {srgb} < {prev_srgb}");
        if i > 0 && i < 1000 {
            assert!(lin < x, "linear {lin} must lie strictly below sRGB {x}");
        }
        assert_close(Color::rgb(lin, lin, lin).linear_to_srgb().r, x, 1e-5, &format!("s2l2s({x})"));
        assert_close(Color::rgb(srgb, srgb, srgb).srgb_to_linear().r, x, 1e-5, &format!("l2s2l({x})"));
        prev_lin = lin;
        prev_srgb = srgb;
    }

    let s2l_gap = (Color::srgb_component_to_linear(0.04046) - Color::srgb_component_to_linear(0.04045)).abs();
    assert!(s2l_gap < 1e-5, "srgb_to_linear discontinuity at knee: {s2l_gap}");
    let l2s_gap = (Color::linear_component_to_srgb(0.003_130_9) - Color::linear_component_to_srgb(0.003_130_8)).abs();
    assert!(l2s_gap < 1e-4, "linear_to_srgb discontinuity at knee: {l2s_gap}");
}

#[test]
fn from_pixel_extracts_channels_and_defaults_zero_alpha_to_opaque() {
    let cases: &[(u32, [f32; 4], &str)] = &[
        (0x40C8_6408, [0.577_580_45, 0.127_437_68, 0.002_428_216, 64.0 / 255.0], "0x40C86408"),
        (0x00FF_8040, [1.0, 0.215_860_5, 0.051_269_457, 1.0], "0x00FF8040"),
        (0x0000_0000, [0.0, 0.0, 0.0, 1.0], "0x00000000"),
        (0x00FF_FFFF, [1.0, 1.0, 1.0, 1.0], "0x00FFFFFF"),
        (0xFF00_0000, [0.0, 0.0, 0.0, 1.0], "0xFF000000"),
        (0xFFFF_0000, [1.0, 0.0, 0.0, 1.0], "0xFFFF0000"),
        (0xFF00_FF00, [0.0, 1.0, 0.0, 1.0], "0xFF00FF00"),
        (0xFF00_00FF, [0.0, 0.0, 1.0, 1.0], "0xFF0000FF"),
    ];
    for &(pixel, want, label) in cases {
        assert_color_close(Color::from_pixel(pixel), want, EPS, label);
    }
}

#[test]
fn srgb_u8_roundtrip_is_exact_through_the_lut_pair() {
    // Permute channels per step so r != g != b while every channel covers 0..=255.
    for v in 0..=255u8 {
        let (r, g, b) = (v, v.wrapping_add(85), v.wrapping_add(170));
        let pixel = 0xFF00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        let c = Color::from_pixel(pixel);
        assert_eq!(Color::linear_component_to_srgb_u8(c.r), r, "r channel, r={r}");
        assert_eq!(Color::linear_component_to_srgb_u8(c.g), g, "g channel, g={g}");
        assert_eq!(Color::linear_component_to_srgb_u8(c.b), b, "b channel, b={b}");
    }
}

#[test]
fn from_pixel_lut_matches_direct_srgb_conversion_bit_exactly() {
    for v in 0..=255u8 {
        let (r, g, b) = (v, v.wrapping_add(85), v.wrapping_add(170));
        let pixel = 0xFF00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        let c = Color::from_pixel(pixel);
        assert_eq!(c.r.to_bits(), Color::srgb_component_to_linear(f32::from(r) / 255.0).to_bits(), "r={r}");
        assert_eq!(c.g.to_bits(), Color::srgb_component_to_linear(f32::from(g) / 255.0).to_bits(), "g={g}");
        assert_eq!(c.b.to_bits(), Color::srgb_component_to_linear(f32::from(b) / 255.0).to_bits(), "b={b}");
    }
}

#[test]
fn interpolated_bytes_round_once_and_saturate() {
    for low in u8::MIN..u8::MAX {
        let middle = f32::from(low) + 0.5;
        assert_eq!(Color::round_byte(middle.next_down()), low);
        assert_eq!(Color::round_byte(middle), low + 1);
    }
    assert_eq!(Color::round_byte(f32::NAN), 0);
    assert_eq!(Color::round_byte(-10.0), 0);
    assert_eq!(Color::round_byte(300.0), 255);
}

#[test]
fn normalized_channels_quantize_to_the_nearest_byte() {
    for v in u8::MIN..=u8::MAX {
        assert_eq!(Color::channel(f32::from(v) / 255.0), v);
    }
    for low in u8::MIN..u8::MAX {
        let middle = (f32::from(low) + 0.5) / 255.0;
        assert_eq!(Color::channel(middle.next_down()), low);
        assert_eq!(Color::channel(middle), low + 1);
    }
    assert_eq!(Color::channel(-0.2), 0);
    assert_eq!(Color::channel(f32::NAN), 0);
    assert_eq!(Color::channel(f32::NEG_INFINITY), 0);
    assert_eq!(Color::channel(f32::INFINITY), 255);
}

#[test]
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "quantization rounds a clamped value to a byte and the sweep indices fit exactly in f32"
)]
fn linear_component_to_srgb_u8_matches_the_arithmetic_form() {
    let arithmetic = |c: f32| Color::rgb(c, c, c).linear_to_srgb().r.clamp(0.0, 1.0) * 255.0;
    for i in -20_000i32..=220_000 {
        let c = i as f32 / 200_000.0;
        let got = Color::linear_component_to_srgb_u8(c);
        let scaled = arithmetic(c);
        let reference = linear_to_srgb_scaled_f64(f64::from(c));
        for (oracle, scaled) in [("arithmetic", f64::from(scaled)), ("f64_ref", reference)] {
            let want = scaled.round() as u8;
            if got != want {
                let midpoint_distance = (scaled - scaled.floor() - 0.5).abs();
                assert!(
                    got.abs_diff(want) == 1 && midpoint_distance < 1e-4,
                    "c={c}: got {got}, {oracle} {want}, scaled {scaled}"
                );
            }
        }
    }

    for j in 0..255u8 {
        let below = srgb_to_linear_f64_as_f32((f64::from(j) + 0.49) / 255.0);
        let above = srgb_to_linear_f64_as_f32((f64::from(j) + 0.51) / 255.0);
        assert_eq!(Color::linear_component_to_srgb_u8(below), j, "below midpoint {j}");
        assert_eq!(Color::linear_component_to_srgb_u8(above), j + 1, "above midpoint {j}");
    }

    for (c, want) in [
        (f32::NAN, 0),
        (f32::NEG_INFINITY, 0),
        (-1.0, 0),
        (-0.0, 0),
        (0.0, 0),
        (1.0, 255),
        (2.0, 255),
        (f32::INFINITY, 255),
    ] {
        assert_eq!(Color::linear_component_to_srgb_u8(c), want, "edge c={c:?}");
        assert_eq!(Color::linear_component_to_srgb_u8(c), arithmetic(c).round() as u8, "arithmetic c={c:?}");
    }
}

#[test]
fn point_arithmetic_and_point_size_defaults() {
    let (a, b) = (Point::new(1.5, -2.25), Point::new(4.0, 7.5));
    assert_eq!(a + b, Point::new(5.5, 5.25));
    assert_eq!(a - b, Point::new(-2.5, -9.75));
    assert_eq!(b - a, Point::new(2.5, 9.75));
    assert_eq!((a + b) - b, a);
    assert_eq!(Point::default(), Point::ZERO);
    assert_eq!(Point::ZERO, Point::new(0.0, 0.0));

    let s = Size::new(100.0, 200.0);
    assert_eq!(s, Size { width: 100.0, height: 200.0 });
    assert_eq!(Size::default(), Size::ZERO);
    assert_eq!(Size::ZERO, Size::new(0.0, 0.0));
}

#[test]
fn rect_accessors_and_zero_default() {
    let r = Rect::new(-10.0, 20.0, 100.0, 50.0);
    assert_eq!(r.origin(), Point::new(-10.0, 20.0));
    assert_eq!(r.size(), Size::new(100.0, 50.0));
    assert_eq!(r.right().to_bits(), 90.0_f32.to_bits());
    assert_eq!(r.bottom().to_bits(), 70.0_f32.to_bits());
    assert_eq!(Rect::default(), Rect::ZERO);
    assert_eq!(Rect::ZERO, Rect::new(0.0, 0.0, 0.0, 0.0));
}

#[test]
fn rect_contains_enforces_half_open_bounds_on_all_four_edges() {
    // x in [-10, 20), y in [20, 70): asymmetric origin and size keep axes distinguishable.
    let r = Rect::new(-10.0, 20.0, 30.0, 50.0);
    let cases = [
        (Point::new(5.0, 45.0), true, "interior"),
        (Point::new(-10.0, 45.0), true, "left edge inclusive"),
        (Point::new(-10.001, 45.0), false, "just left of left edge"),
        (Point::new(19.999, 45.0), true, "just inside right edge"),
        (Point::new(20.0, 45.0), false, "right edge exclusive"),
        (Point::new(5.0, 20.0), true, "top edge inclusive"),
        (Point::new(5.0, 19.999), false, "just above top edge"),
        (Point::new(5.0, 69.999), true, "just inside bottom edge"),
        (Point::new(5.0, 70.0), false, "bottom edge exclusive"),
        (Point::new(-10.0, 20.0), true, "top-left corner inclusive"),
        (Point::new(20.0, 20.0), false, "top-right corner exclusive"),
        (Point::new(-10.0, 70.0), false, "bottom-left corner exclusive"),
        (Point::new(20.0, 70.0), false, "bottom-right corner exclusive"),
    ];
    for (pt, want, label) in cases {
        assert_eq!(r.contains(pt), want, "{label}: {pt:?} in {r:?}");
    }

    for empty in [
        Rect::new(5.0, 5.0, 0.0, 0.0),
        Rect::new(5.0, 5.0, 0.0, 10.0),
        Rect::new(5.0, 5.0, 10.0, 0.0),
    ] {
        assert!(!empty.contains(Point::new(5.0, 5.0)), "empty rect {empty:?} contains origin");
    }
}

#[test]
fn rect_intersects_requires_strict_overlap_on_both_axes() {
    // Anchor spans x in (10, 40), y in (20, 70). Each negative case isolates one axis/edge.
    let a = Rect::new(10.0, 20.0, 30.0, 50.0);
    let cases = [
        (Rect::new(25.0, 40.0, 30.0, 50.0), true, "partial overlap"),
        (Rect::new(15.0, 30.0, 5.0, 10.0), true, "strictly contained"),
        (Rect::new(40.0, 25.0, 10.0, 35.0), false, "touching right edge only"),
        (Rect::new(0.0, 25.0, 10.0, 35.0), false, "touching left edge only"),
        (Rect::new(15.0, 70.0, 20.0, 10.0), false, "touching bottom edge only"),
        (Rect::new(15.0, 0.0, 20.0, 20.0), false, "touching top edge only"),
        (Rect::new(50.0, 25.0, 10.0, 35.0), false, "disjoint on X only (right)"),
        (Rect::new(-10.0, 25.0, 15.0, 35.0), false, "disjoint on X only (left)"),
        (Rect::new(15.0, 80.0, 20.0, 10.0), false, "disjoint on Y only (below)"),
        (Rect::new(15.0, -10.0, 20.0, 15.0), false, "disjoint on Y only (above)"),
        (Rect::new(20.0, 40.0, 0.0, 0.0), true, "zero-size strictly inside"),
        (Rect::new(10.0, 40.0, 0.0, 0.0), false, "zero-size on left edge"),
        (Rect::new(200.0, 40.0, 0.0, 0.0), false, "zero-size outside"),
    ];
    for (other, want, label) in cases {
        assert_eq!(a.intersects(&other), want, "{label} (a vs other)");
        assert_eq!(other.intersects(&a), want, "{label} (other vs a)");
    }

    let z = Rect::new(20.0, 40.0, 0.0, 0.0);
    assert!(!z.intersects(&z), "coincident zero-size rects do not intersect");
}

#[test]
fn rect_contains_rounded_clamps_radius_and_excludes_corner_cutouts() {
    // Wide rect: oversized radius clamps to height / 2 = 10 without panicking in clamp().
    let wide = Rect::new(10.0, 20.0, 80.0, 20.0);
    assert!(wide.contains_rounded(Point::new(10.0, 20.0), -5.0), "negative radius clamps to 0");
    assert!(!wide.contains_rounded(Point::new(11.0, 21.0), 50.0), "wide cap corner cutout");
    assert!(wide.contains_rounded(Point::new(13.0, 23.0), 50.0), "inside wide semicircle cap");
    assert!(wide.contains_rounded(Point::new(50.0, 20.0), 50.0), "wide top straight edge");

    // Tall rect: oversized radius clamps to width / 2 = 10 (distinct from height / 2 = 40).
    let tall = Rect::new(10.0, 20.0, 20.0, 80.0);
    assert!(!tall.contains_rounded(Point::new(11.0, 21.0), 50.0), "tall cap corner cutout");
    assert!(tall.contains_rounded(Point::new(13.0, 23.0), 50.0), "inside tall semicircle cap");
    assert!(tall.contains_rounded(Point::new(10.0, 60.0), 50.0), "tall left straight edge");
}

#[test]
fn ease_out_expo_hits_exact_dyadic_half_lives_and_clamps_at_one() {
    // For 1 - 2^(-10t), every 0.1 step halves the remaining distance to 1.0.
    let dyadic_anchors = [
        (0.0, 0.0),
        (0.1, 0.5),
        (0.2, 0.75),
        (0.3, 0.875),
        (0.5, 0.968_75),
        (0.8, 255.0 / 256.0),
    ];
    for (t, want) in dyadic_anchors {
        assert_close(ease_out_expo(t), want, EPS, &format!("ease_out_expo({t})"));
    }

    for t in [1.0, 1.5, 10.0] {
        assert_eq!(ease_out_expo(t).to_bits(), 1.0_f32.to_bits(), "clamp at t={t}");
    }

    let (mut prev, mut prev_delta) = (ease_out_expo(0.0), f32::INFINITY);
    for i in 1..=100u16 {
        let t = f32::from(i) / 100.0;
        let val = ease_out_expo(t);
        let delta = val - prev;
        assert!(delta >= 0.0, "non-monotonic at t={t}: {val} < {prev}");
        if i < 100 {
            assert!(delta < prev_delta, "not strictly decelerating at t={t}: {delta} >= {prev_delta}");
        }
        prev = val;
        prev_delta = delta;
    }
}
