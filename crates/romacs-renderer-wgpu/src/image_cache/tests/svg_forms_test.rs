use super::*;

const ANIMATED: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="red"><animate attributeName="opacity" from="1" to="0" dur="1s" repeatCount="indefinite"/></rect></svg>"#;
const STATIC: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="red"/></svg>"#;

fn decode_frame(bytes: &[u8], frame: u64) -> Option<DecodedPixels> {
    decode_pixels(
        bytes,
        ImageSizeSpec::default(),
        ImageRotation::None,
        ImageColorContext::default(),
        ImageRealization::default(),
        ImageFrameIndex::new(frame),
    )
}

/// GNU renders an SVG as one static frame, SMIL animation or not, and
/// ignores `:index` for it.
#[test]
fn svg_data_ignores_index_like_gnu() {
    for bytes in [STATIC, ANIMATED] {
        let first = decode_frame(bytes, 0).expect("static first frame");
        let indexed = decode_frame(bytes, 7).expect("static SVG ignores index");
        assert_eq!(first.rgba, indexed.rgba);
        assert!(indexed.embedded.is_empty());
    }
}
