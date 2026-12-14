/// Run a test on the GUI evaluator's 64 MiB stack.
pub(crate) fn on_evaluator<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(64 << 20).spawn(f).unwrap().join().unwrap()
}
