fn now_nanos() -> i128 {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    i128::try_from(elapsed.as_nanos()).unwrap()
}
