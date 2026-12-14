use super::*;

// A store rebuild can move a font. Keep the recorded face and selector
// even when the catalog contains several styles or a family alias.
fn fixture_file(recorded: &str, family: &str, weight: i64, slant: i64) -> Option<String> {
    use std::path::Path;
    let path = Path::new(recorded);
    if path.exists() {
        return Some(recorded.to_owned());
    }
    for face in crate::entity::list(Some(family)) {
        if face.family == family
            && face.index == 0
            && face.weight == weight
            && face.slant == slant
            && face.width == 100
            && Path::new(&face.file).file_name() == path.file_name()
        {
            return Some(face.file);
        }
    }
    eprintln!("skipping: {recorded} missing and no matching face in the catalog");
    None
}

fn noto_sans_fixture() -> Option<String> {
    fixture_file(
        "/nix/store/7lrhms8rphrd8ywphjbvjyll57pkim64-noto-fonts-2025.11.01/share/fonts/noto/NotoSans[wdth,wght].ttf",
        "Noto Sans",
        80,
        100,
    )
}

/// Ground truth from GNU Emacs 31.0.50 cairo on this machine
/// (Xvfb, `(font-info (find-font (font-spec :family ...)))`).
fn assert_gnu_probe(file: Option<String>, size: u32, expect: FontPxMetrics) {
    let Some(file) = file else { return };
    let got = probe_font_px_metrics(&file, 0, size, None).expect("probe succeeds");
    assert_eq!(got, expect, "probe of {file} at px={size}");
}

#[test]
fn gnu_parity_noto_sans_px1() {
    // GNU font-info: "... 1 3 0 0 0 1 2 1 0 1" => size 1 height 3
    // max-width 1 ascent 2 descent 1 space-width 0 average-width 1.
    assert_gnu_probe(
        noto_sans_fixture(),
        1,
        FontPxMetrics { underline: romacs_display_protocol::font::FontUnderline { position: 0, thickness: 0 },
            pixel_size: 1,
            height: 3,
            ascent: 2,
            descent: 1,
            max_width: 1,
            space_width: 0,
            average_width: 1,
        },
    );
}

#[test]
fn gnu_parity_hack_px1() {
    // GNU font-info: "... 1 2 0 0 0 1 1 1 1 1".
    assert_gnu_probe(
        fixture_file(
            "/nix/store/b7ybgcl00ak8q66bc0w15vfnyly4g13k-hack-font-3.003/share/fonts/truetype/Hack-Italic.ttf",
            "Hack",
            80,
            200,
        ),
        1,
        FontPxMetrics { underline: romacs_display_protocol::font::FontUnderline { position: 0, thickness: 0 },
            pixel_size: 1,
            height: 2,
            ascent: 1,
            descent: 1,
            max_width: 1,
            space_width: 1,
            average_width: 1,
        },
    );
}

#[test]
fn gnu_parity_dejavu_sans_mono_px1() {
    // GNU font-info: "... 1 2 0 0 0 1 1 1 1 1".
    assert_gnu_probe(
        fixture_file(
            "/nix/store/b5gf37jp4y3965bp6x9wanzqchkkvbvs-dejavu-fonts-2.37/share/fonts/truetype/DejaVuSansMono-BoldOblique.ttf",
            "DejaVu Sans Mono",
            200,
            210,
        ),
        1,
        FontPxMetrics { underline: romacs_display_protocol::font::FontUnderline { position: 0, thickness: 0 },
            pixel_size: 1,
            height: 2,
            ascent: 1,
            descent: 1,
            max_width: 1,
            space_width: 1,
            average_width: 1,
        },
    );
}

#[test]
fn noto_sans_named_instances_cover_thin_to_black() {
    let Some(file) = noto_sans_fixture() else { return };
    let weights = named_instance_wght_values(&file, 0);
    // GNU/fontconfig snap requests to these; the fvar table must expose the
    // standard weight ladder (no synthesized 350/950).
    for w in [100u16, 200, 300, 400, 500, 600, 700, 800, 900] {
        assert!(
            weights.contains(&w),
            "expected instance weight {w} in {weights:?}"
        );
    }
    assert!(!weights.contains(&350), "350 is not a named instance");
    assert!(!weights.contains(&950), "950 is not a named instance");
}

/// The variation data `FreeType` reads from a pinned variable font: its named
/// instances' weights and axis tuples, and the `wght` the probe applies,
/// seen in the glyph outline it draws.
#[test]
fn noto_sans_mono_variations_reach_freetype() {
    let file = romacs_test_fonts::noto_sans_mono_variable().to_str().unwrap();
    assert_eq!(named_instance_wght_values(file, 0), [100, 200, 300, 400, 500, 600, 700, 800, 900]);
    let wght = u32::from_be_bytes(*b"wght");
    let coords = |instance: u32| -> Vec<(u32, u32)> {
        named_instance_variation_coords(file, instance << 16).iter().map(|coord| (coord.tag(), coord.value_bits())).collect()
    };
    assert_eq!(coords(1), [(wght, 100f32.to_bits())]);
    assert_eq!(coords(5), [(wght, 500f32.to_bits())]);
    assert_eq!(coords(9), [(wght, 900f32.to_bits())]);
    assert_eq!(coords(10), Vec::new(), "there are nine named instances");
    // The stem of `l` thickens with the weight applied.
    let stem = |weight: Option<f32>| {
        let library = Library::init().unwrap();
        let mut face = library.new_face(file, 0).unwrap();
        if let Some(weight) = weight {
            apply_wght_axis(&library, &mut face, weight);
        }
        face.set_pixel_sizes(64, 64).unwrap();
        face.load_char(usize::from(b'l'), LoadFlag::NO_HINTING).unwrap();
        let metrics = face.glyph().metrics();
        (metrics.width, metrics.horiBearingX)
    };
    assert_eq!([None, Some(100.0), Some(700.0), Some(900.0)].map(stem),
               [(1884, 328), (1761, 410), (2007, 246), (2130, 164)]);
}

#[test]
fn named_weights_round_before_filtering_the_css_range() {
    for (fixed, expected) in [
        (-0x8000, None),
        (0x7fff, None),
        (0x8000, Some(1)),
        ((400 << 16) + 0x7fff, Some(400)),
        ((400 << 16) + 0x8000, Some(401)),
        ((1000 << 16) + 0x7fff, Some(1000)),
        ((1000 << 16) + 0x8000, None),
        (ft::FT_Fixed::MAX, None),
    ] {
        assert_eq!(named_weight(fixed), expected);
    }
}
