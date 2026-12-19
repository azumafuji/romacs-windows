//! Why an external surface stream ended, as Lisp reads it in
//! `(romacs-surface-stream-ended STREAM-ID REASON)`.

/// How a stream's import thread ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceStreamEnd {
    /// The peer closed its end of the socket.
    Closed,
    /// The stream broke or carried what cannot be read, its hello shared
    /// no class, or the GPU did not finish a paint in time.
    Error,
}

impl SurfaceStreamEnd {
    /// The REASON symbol's name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Error => "error",
        }
    }
}
