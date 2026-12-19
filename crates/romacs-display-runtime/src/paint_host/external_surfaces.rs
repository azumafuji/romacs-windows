//! The session's side of other processes' pictures
//! (`crate::external_frames`): streams attached and detached, and their
//! producers bound to surfaces, here and now, so a paint that comes next
//! finds its binding.

use std::os::unix::net::UnixStream;

use super::PaintSender;
use crate::external_frames::{Key, StreamId};
use crate::thread_comm::AssetCommand;

impl PaintSender {
    /// The browser helper's stream: the same for every helper the session
    /// starts, so its pages' bindings outlive a helper's restart.
    #[must_use]
    pub fn browser_stream(&self) -> u64 { self.browser_stream.0 }

    /// STREAM is stream `stream_id`'s socket from now on, a restarted
    /// peer's (the browser helper's, on [`Self::browser_stream`]): the
    /// last socket's thread ends. False while the channel is full.
    ///
    /// # Errors
    /// The render thread is gone.
    pub fn reattach_external_frames(&self, stream_id: u64, stream: UnixStream) -> Result<bool, String> {
        romacs_display_protocol::call_count::count("sender.reattach_external_frames");
        self.attach_stream(StreamId(stream_id), stream)
    }

    /// A new stream on STREAM, another process's frame socket: its id. The
    /// display reads it from now on.
    ///
    /// # Errors
    /// The channel is full, or the render thread is gone; nothing is
    /// attached.
    pub fn attach_external_frames(&self, stream: UnixStream) -> Result<u64, String> {
        romacs_display_protocol::call_count::count("sender.attach_external_frames");
        let id = self.external_bindings.new_stream();
        match self.attach_stream(id, stream) {
            Ok(true) => Ok(id.0),
            Ok(false) => {
                self.external_bindings.close_stream(id);
                Err("the display's channel is full".to_owned())
            }
            Err(error) => {
                self.external_bindings.close_stream(id);
                Err(error)
            }
        }
    }

    fn attach_stream(&self, id: StreamId, stream: UnixStream) -> Result<bool, String> {
        self.external_bindings.open_stream(id);
        self.send_asset(AssetCommand::ExternalFramesAttach { stream_id: id.0, stream })
    }

    /// Stream `stream_id` is detached: its producers' paints are dropped at
    /// once, and its socket closed. Whether it was attached.
    ///
    /// # Errors
    /// The channel is full, or the render thread is gone: the stream
    /// stays attached, for a retry.
    pub fn detach_external_frames(&self, stream_id: u64) -> Result<bool, String> {
        romacs_display_protocol::call_count::count("sender.detach_external_frames");
        let id = StreamId(stream_id);
        if !self.external_bindings.is_open(id) {
            return Ok(false);
        }
        if !self.send_asset(AssetCommand::ExternalFramesDetach { stream_id })? {
            return Err("the display's channel is full".to_owned());
        }
        Ok(self.external_bindings.close_stream(id))
    }

    /// Whether stream `stream_id` is attached, not since detached.
    #[must_use]
    pub fn external_frames_attached(&self, stream_id: u64) -> bool { self.external_bindings.is_open(StreamId(stream_id)) }

    /// Paints of PRODUCER on stream `stream_id` draw as SURFACE, from the
    /// next one on: bound here and now, so the producer, shown next,
    /// paints into it. A surface it showed as before keeps its last
    /// picture until its owner frees it.
    pub fn bind_external_surface(&self, stream_id: u64, producer: u64, surface: u32) {
        romacs_display_protocol::call_count::count("sender.bind_external_surface");
        self.external_bindings.bind(Key { stream: StreamId(stream_id), producer }, surface);
    }

    /// PRODUCER's paints on stream `stream_id` are dropped from now on; the
    /// surface keeps its last picture until it is freed. The surface it
    /// was bound to.
    pub fn unbind_external_surface(&self, stream_id: u64, producer: u64) -> Option<u32> {
        romacs_display_protocol::call_count::count("sender.unbind_external_surface");
        self.external_bindings.unbind(Key { stream: StreamId(stream_id), producer })
    }
}
