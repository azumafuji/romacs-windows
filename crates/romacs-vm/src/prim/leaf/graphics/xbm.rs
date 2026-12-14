//! Raw XBM image data. Strings and bool-vectors both store the low bit first.
use super::{Leaf, Spec, Value};
use crate::data::{BoolVector, Object};
use std::borrow::Cow;
use std::fmt::Write;

/// Compiled Lisp can supply a final byte with nonzero unused bits. They
/// belong to neither the image nor the cache key.
pub(super) fn packed_bits(bits: &BoolVector) -> Cow<'_, [u8]> {
    let used = bits.len % 8;
    if used != 0 && bits.bytes.last().is_some_and(|byte| byte >> used != 0) {
        let mut clean = bits.clone();
        clean.mask_padding();
        Cow::Owned(clean.bytes)
    } else {
        Cow::Borrowed(&bits.bytes)
    }
}

struct Bitmap {
    width: usize,
    height: usize,
    stride: usize,
}

impl Bitmap {
    fn dimensions(spec: &Spec) -> Option<Self> {
        let dim = |key| spec.get(key).and_then(Value::index_value);
        let width = dim(":data-width")?;
        let height = dim(":data-height")?;
        let stride = dim(":stride").unwrap_or(width);
        Some(Self {
            width,
            height,
            stride,
        })
    }

    fn accepts(&self, cx: &Leaf<'_>, data: Value) -> bool {
        let row_bytes = self.stride / 8;
        if let Some(rows) = cx.vector_slots(data) {
            return rows.get(..self.height).is_some_and(|rows| {
                rows.iter().all(|&row| {
                    if let Some(string) = cx.vm.str_view(row) {
                        string.chars >= row_bytes
                    } else {
                        cx.bool_vector_size(row)
                            .is_some_and(|bits| bits >= self.width)
                    }
                })
            });
        }
        // Positive dimensions are checked by parse_image_spec. GNU counts
        // string characters here, even though its loader reads packed bytes.
        if let Some(string) = cx.vm.str_view(data) {
            return string.chars / self.height >= row_bytes;
        }
        (self.height == 1 || self.stride == self.width.next_multiple_of(8))
            && cx
                .bool_vector_size(data)
                .is_some_and(|bits| bits / self.height >= self.stride)
    }

    fn write_row(&self, out: &mut String, row: &[u8]) {
        let whole = self.width / 8;
        for i in 0..self.width.div_ceil(8) {
            let mut byte = row.get(i).copied().unwrap_or(0);
            if i == whole {
                byte &= (1 << (self.width % 8)) - 1;
            }
            if !out.ends_with('\n') {
                out.push_str(", ");
            }
            let _ = write!(out, "0x{byte:02x}");
        }
    }

    fn file(&self, cx: &Leaf<'_>, data: Value) -> Vec<u8> {
        let (width, height) = (self.width, self.height);
        let mut out = format!(
            "#define image_width {width}\n#define image_height {height}\nstatic char image_bits[] = {{\n"
        );
        if let Some(rows) = cx.vector_slots(data) {
            for &row in rows.iter().take(height) {
                self.write_row(&mut out, &cx.bitmap_bytes(row));
            }
        } else {
            let bytes = cx.bitmap_bytes(data);
            // A multi-row bool-vector must be byte-aligned. For strings
            // image.c takes the whole bytes of the stride, even for zero.
            for y in 0..height {
                let start = y * (self.stride / 8);
                self.write_row(&mut out, bytes.get(start..).unwrap_or_default());
            }
        }
        out.push_str("};\n");
        out.into_bytes()
    }
}

impl Leaf<'_> {
    pub(crate) fn bool_vector_size(&self, value: Value) -> Option<usize> {
        match self.vm.object_if(value) {
            Some(Object::BoolVector(bits)) => Some(bits.len),
            _ => None,
        }
    }

    fn bitmap_bytes(&self, value: Value) -> Cow<'_, [u8]> {
        if let Some(string) = self.vm.str_view(value) {
            return Cow::Borrowed(string.bytes());
        }
        match self.vm.object_if(value) {
            Some(Object::BoolVector(bits)) => packed_bits(bits),
            _ => Cow::Borrowed(&[]),
        }
    }

    pub(super) fn raw_xbm_valid(&self, spec: &Spec, data: Value) -> bool {
        Bitmap::dimensions(spec).is_some_and(|bitmap| bitmap.accepts(self, data))
    }

    pub(super) fn xbm_bits_file(&self, spec: &Spec, data: Value) -> Option<Vec<u8>> {
        Some(Bitmap::dimensions(spec)?.file(self, data))
    }
}

#[cfg(test)]
mod tests {
    use super::{Bitmap, BoolVector, Cow, packed_bits};

    #[test]
    fn padding_changes_neither_the_cache_key_nor_the_bitmap() {
        let mut bits = BoolVector {
            len: 10,
            bytes: vec![0x34, 0xfd],
        };
        assert_eq!(&*packed_bits(&bits), &[0x34, 0x01]);
        assert_eq!(bits.bytes, [0x34, 0xfd]);
        bits.mask_padding();
        assert!(matches!(packed_bits(&bits), Cow::Borrowed(_)));
    }

    #[test]
    fn bitmap_rows_keep_low_bits_and_zero_fill_short_rows() {
        let bitmap = Bitmap {
            width: 10,
            height: 2,
            stride: 16,
        };
        let mut out = String::from("\n");
        bitmap.write_row(&mut out, &[0x12, 0xfd]);
        bitmap.write_row(&mut out, &[0x81]);
        assert_eq!(out, "\n0x12, 0x01, 0x81, 0x00");
    }
}
