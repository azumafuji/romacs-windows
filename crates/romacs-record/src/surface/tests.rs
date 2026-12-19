use super::*;

fn shm() -> ShmPaint {
    ShmPaint { producer: 7, seq: 3, region: 2, offset: 64, width: 320, height: 200, stride: 1280, format: PixelFormat::Bgra8Srgb }
}

fn dmabuf(planes: usize) -> DmabufPaint {
    let plane = Plane { stride: 1280, offset: 0, size: 256_000 };
    DmabufPaint { producer: 9, seq: 1, width: 320, height: 200, fourcc: u32::from_le_bytes(*b"AR24"), modifier: 0, planes: vec![plane; planes] }
}

#[test]
fn the_class_is_frozen() {
    assert_eq!(surface_class(), ClassRange::new(5, "surface-frames", 1..=1));
    assert_eq!((REGION_MAP, REGION_UNMAP, SHM_PAINT, DMABUF_PAINT, ACK), (1, 2, 3, 4, 5));
}

#[test]
fn each_record_reads_back() {
    let map = RegionMap { region: 2, size: 4096 };
    assert_eq!(RegionMap::decode(&map.encode()), Ok(map));
    assert_eq!(read_region_unmap(&region_unmap(2)), Ok(2));
    assert_eq!(ShmPaint::decode(&shm().encode()), Ok(shm()));
    assert_eq!(DmabufPaint::decode(&dmabuf(4).encode()), Ok(dmabuf(4)));
    assert_eq!(read_ack(&ack(7, 3)), Ok((7, 3)));
}

/// The bytes on the wire, as `doc/external-surfaces.org` gives them.
#[test]
fn the_layouts_are_frozen() {
    let bytes = shm().encode();
    assert_eq!(bytes.len(), 48);
    assert_eq!(bytes[..8], 7u64.to_le_bytes());
    assert_eq!(bytes[32..36], 320u32.to_le_bytes());
    assert_eq!(bytes[44..48], 2u32.to_le_bytes(), "format last");
    assert_eq!(RegionMap { region: 1, size: 2 }.encode().len(), 16);
    assert_eq!(dmabuf(1).encode().len(), 8 + 8 + 4 + 4 + 4 + 8 + 1 + 20);
    assert_eq!(ack(1, 2), [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn a_short_payload_is_truncated() {
    for cut in [0, 7, 47] {
        assert_eq!(ShmPaint::decode(&shm().encode()[..cut]), Err(SurfaceError::Truncated), "{cut}");
    }
    assert_eq!(RegionMap::decode(&[0; 15]), Err(SurfaceError::Truncated));
    assert_eq!(read_region_unmap(&[0; 7]), Err(SurfaceError::Truncated));
    assert_eq!(read_ack(&[0; 15]), Err(SurfaceError::Truncated));
    let whole = dmabuf(2).encode();
    assert_eq!(DmabufPaint::decode(&whole[..whole.len() - 1]), Err(SurfaceError::Truncated));
}

#[test]
fn an_unknown_format_is_refused() {
    let mut bytes = shm().encode();
    for code in [0u32, 5, u32::MAX] {
        bytes[44..48].copy_from_slice(&code.to_le_bytes());
        assert_eq!(ShmPaint::decode(&bytes), Err(SurfaceError::Format(code)));
    }
    for code in 1..=4 {
        assert_eq!(PixelFormat::from_wire(code).map(|format| format as u32), Ok(code));
    }
}

#[test]
fn planes_are_one_to_four() {
    let mut bytes = dmabuf(4).encode();
    bytes[36] = 5;
    assert_eq!(DmabufPaint::decode(&bytes), Err(SurfaceError::Planes(5)));
    bytes[36] = 0;
    assert_eq!(DmabufPaint::decode(&bytes[..37]), Err(SurfaceError::Planes(0)));
}

#[test]
fn a_region_is_one_byte_to_64_mib() {
    let map = |size| RegionMap::decode(&RegionMap { region: 1, size }.encode());
    assert_eq!(map(0), Err(SurfaceError::RegionSize(0)));
    assert_eq!(map(MAX_REGION + 1), Err(SurfaceError::RegionSize(MAX_REGION + 1)));
    assert!(map(1).is_ok() && map(MAX_REGION).is_ok());
}

#[test]
fn a_picture_spans_its_last_row_only_to_its_pixels() {
    assert_eq!(shm().span(), Ok(Span { offset: 64, len: 199 * 1280 + 320 * 4 }));
    let tight = ShmPaint { stride: 4, width: 1, height: 1, ..shm() };
    assert_eq!(tight.span(), Ok(Span { offset: 64, len: 4 }));
}

#[test]
fn impossible_geometry_is_refused_without_overflow() {
    let bad = |paint: ShmPaint| assert_eq!(paint.span(), Err(SurfaceError::Geometry), "{paint:?}");
    bad(ShmPaint { width: 0, ..shm() });
    bad(ShmPaint { height: 0, ..shm() });
    bad(ShmPaint { stride: 1279, ..shm() });
    bad(ShmPaint { width: u32::MAX, stride: u32::MAX, ..shm() });
    bad(ShmPaint { offset: u64::MAX - 10, ..shm() });
    let huge = ShmPaint { width: 1, height: u32::MAX, stride: u32::MAX, offset: 0, ..shm() };
    assert_eq!(huge.span().map(|span| span.len), Ok(u64::from(u32::MAX - 1) * u64::from(u32::MAX) + 4));
}
