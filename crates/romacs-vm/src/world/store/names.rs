//! Recognize a world's files among unrelated store entries.

/// Whether NAME is a world's file in a store: a key, a dot and a suffix.
pub(super) fn world_file(name: &str) -> Option<(&str, &str)> {
    let (key, suffix) = name.split_at_checked(64)?;
    let suffix = suffix.strip_prefix('.')?;
    key.bytes().all(|b| b.is_ascii_hexdigit()).then_some((key, suffix))
}

/// Whether NAME is a digest-cache entry's: `identity_name`'s shape.
pub(super) fn identity_entry(name: &str) -> bool {
    // A file read's entry (`World::read_entry`) is named alike, prefixed.
    let name = name.strip_prefix("read-").unwrap_or(name);
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let fields: Vec<&str> = name.split('-').collect();
    fields.len() == 5 && fields[..3].iter().all(|f| digits(f))
        && fields[3..].iter().all(|f| f.split_once('.').is_some_and(|(a, b)| digits(a) && digits(b)))
}

#[test]
fn a_world_file_needs_a_hex_key_and_a_dot() {
    let key = "a".repeat(64);
    assert_eq!(world_file(&format!("{key}.json")), Some((key.as_str(), "json")));
    assert_eq!(world_file(&format!("{key}.rwi.tmp")), Some((key.as_str(), "rwi.tmp")));
    assert_eq!(world_file(&format!("{}x.json", &key[..63])), None);
    assert_eq!(world_file(&key), None);
}

#[test]
fn a_multibyte_character_crossing_or_following_the_key_is_no_separator() {
    let key = "a".repeat(64);
    assert_eq!(world_file(&format!("{}λ.json", &key[..63])), None);
    assert_eq!(world_file(&format!("{key}λ.json")), None);
}
