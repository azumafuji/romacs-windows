/// Test frames fit in 16 bits, so their pixel counts are exact as floats.
fn pixels(count: u32) -> f32 {
    f32::from(u16::try_from(count).expect("test frame size"))
}
