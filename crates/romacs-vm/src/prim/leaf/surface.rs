//! Surfaces as Lisp holds them (lisp/graphics/romacs-surface.el): freed
//! at once, and fed by other processes' pictures over a stream
//! (`surface-frames`, `doc/external-surfaces.org`). The display side owns
//! the streams (`romacs_display_runtime::paint_host::PaintSender`); Lisp
//! holds their ids and binds their producers to surfaces it allocates.
use super::{Fault, Leaf, Value, natural_number};
use crate::prim::Out;

type R<T> = std::result::Result<T, Fault>;

/// N as a Lisp integer.
fn integer(n: u64) -> Out {
    i64::try_from(n).map_err(|error| Fault::Error(error.to_string())).and_then(|n| Value::integer(n).map_err(Fault::Error))
}

/// A connection to the local socket PATH, made without waiting: a peer
/// whose listen queue is full refuses it at once (`EAGAIN`) rather than
/// freezing the evaluator. The stream blocks from then on, for the
/// display's import thread.
#[cfg(unix)]
fn connect(path: &std::path::Path) -> std::io::Result<std::os::unix::net::UnixStream> {
    let stream = std::os::unix::net::UnixStream::from(crate::host::connect_local_nonblocking(path)?);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

impl Leaf<'_> {
    /// `romacs-surface-destroy` ID: free a live surface; a freed or unknown
    /// one is left alone, so a finalizer after an explicit destroy is safe.
    /// A producer bound to it is unbound as it goes. ID must be a fixnum.
    pub(crate) fn surface_destroy(&mut self, id: Value) -> Out {
        let n = id.integer_value().ok_or_else(|| Fault::Wrong("fixnump", id))?;
        let Ok(id) = u32::try_from(n) else { return Ok(Value::NIL) };
        self.vm.release_surface_pointer_of(id).map_err(Fault::Error)?;
        let freed = self.vm.ui.with_display(|display| {
            let freed = display.surfaces.remove(id);
            if freed { display.host.free_surface(id); }
            freed
        }).unwrap_or(false);
        if freed {
            // Its glyphs show their text from the next redisplay: every
            // window republishes, as after `force-window-update' nil.
            self.vm.display_state.free_realized_faces();
            return Ok(Value::TRUE);
        }
        Ok(Value::NIL)
    }

    /// `romacs-surface-connect-stream` PATH: connect to the local socket
    /// PATH and attach the connection to the display as a stream of
    /// pictures; its id.
    #[cfg_attr(windows, expect(clippy::unused_self, reason = "Unix attaches the socket stream to the display via self.vm"))]
    pub(crate) fn surface_connect_stream(&mut self, path: Value) -> Out {
        #[cfg(windows)]
        {
            let _ = path;
            Err(Fault::Error(crate::host::unavailable("External surface streams are").to_string()))
        }
        #[cfg(unix)]
        {
            let file = self.string_text(path)?;
            if !self.vm.ui.with_display(|display| display.open).unwrap_or(false) {
                return Err(Fault::Error("no display: surfaces need a GUI session".into()));
            }
            let stream = connect(std::path::Path::new(&file)).map_err(|error| Fault::Error(format!("{file}: {error}")))?;
            let attached = self.vm.ui.with_display(|display| display.host.attach_surface_stream(stream));
            integer(attached.unwrap_or_else(|| Err("the display closed".into())).map_err(Fault::Error)?)
        }
    }

    /// `romacs-surface-detach-stream` STREAM: t when STREAM was attached
    /// and is now detached, nil when it was not. A busy display signals,
    /// the stream still attached.
    pub(crate) fn surface_detach_stream(&mut self, stream: Value) -> Out {
        let stream = natural_number(stream)?;
        let detached = self.vm.ui.with_display(|display| display.host.detach_surface_stream(stream)).unwrap_or(Ok(false));
        Ok(if detached.map_err(Fault::Error)? { Value::TRUE } else { Value::NIL })
    }

    /// `romacs-surface-bind` STREAM PRODUCER: a fresh surface on the open
    /// display that PRODUCER's pictures on STREAM draw as, or nil with no
    /// display.
    pub(crate) fn surface_bind(&mut self, stream: Value, producer: Value) -> Out {
        let (stream, producer) = (natural_number(stream)?, natural_number(producer)?);
        let surface = self.vm.ui.with_display(|display| -> R<Option<u32>> {
            if !display.open { return Ok(None) }
            let surface = display.surfaces.allocate();
            display.host.bind_external_surface(stream, producer, surface).map_err(Fault::Error)?;
            display.surfaces.insert(surface, 0);
            Ok(Some(surface))
        }).transpose()?.flatten();
        surface.map_or(Ok(Value::NIL), |surface| integer(u64::from(surface)))
    }

    /// `romacs-surface-capture-pointer` ID: ask the display to capture the
    /// pointer for surface ID on behalf of the current buffer: t when
    /// asked, nil with no display. ID must be a fixnum naming a live
    /// surface: one never made or destroyed signals, grabbing nothing.
    pub(crate) fn surface_capture_pointer(&mut self, id: Value) -> Out {
        let n = id.integer_value().ok_or_else(|| Fault::Wrong("fixnump", id))?;
        let surface = u32::try_from(n).map_err(|_| Fault::Wrong("natnump", id))?;
        let asked = self.vm.capture_surface_pointer(surface).map_err(Fault::Error)?;
        Ok(if asked { Value::TRUE } else { Value::NIL })
    }

    /// `romacs-surface-release-pointer`: let any capture go. Nil.
    pub(crate) fn surface_release_pointer(&mut self) -> Value {
        self.vm.release_surface_pointer(romacs_display_protocol::surface_pointer::PointerResetReason::Released);
        Value::NIL
    }

    /// `romacs-surface-unbind` STREAM PRODUCER: PRODUCER's pictures on
    /// STREAM are dropped from now on; its surface keeps the last. Nil.
    pub(crate) fn surface_unbind(&mut self, stream: Value, producer: Value) -> Out {
        let (stream, producer) = (natural_number(stream)?, natural_number(producer)?);
        self.vm.ui.with_display(|display| display.host.unbind_external_surface(stream, producer));
        Ok(Value::NIL)
    }
}
