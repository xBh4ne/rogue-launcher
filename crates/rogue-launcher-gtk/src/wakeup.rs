// SPDX-License-Identifier: GPL-3.0-or-later

//! Self-pipe used to wake the GTK main loop from worker threads.
//!
//! Background workers deliver their results through `mpsc` channels. Polling
//! those channels from a timer keeps the process awake even when nothing
//! happens (the previous 16 ms job timer meant ~62 wakeups per second at idle).
//! Each producer instead writes one byte to this pipe; the main loop watches
//! the read end and drains the channels only when there is something to read.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;

use glib::ffi;
use glib::translate::IntoGlib;

/// A non-blocking, close-on-exec pipe.
pub(crate) struct Wakeup {
    read: OwnedFd,
    write: Arc<OwnedFd>,
}

impl Wakeup {
    /// Creates the pipe, or `None` if the process is out of file descriptors
    /// (callers then fall back to the previous polling timer).
    pub(crate) fn new() -> Option<Self> {
        let mut fds = [0i32; 2];
        // SAFETY: `pipe2` only writes the two descriptors into `fds`.
        let result = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
        if result != 0 {
            return None;
        }
        // SAFETY: on success both descriptors are valid and owned by us.
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        // SAFETY: same for the write end.
        let write = Arc::new(unsafe { OwnedFd::from_raw_fd(fds[1]) });
        Some(Self { read, write })
    }

    /// Write end, shared with worker threads.
    pub(crate) fn writer(&self) -> Arc<OwnedFd> {
        self.write.clone()
    }

    /// Discards every pending wakeup byte.
    ///
    /// Call this *before* draining the channels: a job produced while the
    /// callback runs then writes a new byte and wakes the loop again.
    pub(crate) fn clear(&self) {
        drain(self.read.as_raw_fd());
    }

    /// Watches the read end on the GTK main loop without polling.
    ///
    /// `g_unix_fd_add_full` is used directly because the Rust `glib` crate
    /// does not wrap it. The callback returns `true` to keep the source; the
    /// returned [`Watch`] removes it when dropped.
    pub(crate) fn watch(&self, callback: impl FnMut() -> bool + 'static) -> Option<Watch> {
        type Callback = Box<dyn FnMut() -> bool>;
        let boxed: Callback = Box::new(callback);
        let raw = Box::into_raw(Box::new(boxed));
        // SAFETY: `fd` is a live pipe read end, the trampoline matches
        // `GIOFunc` and `raw` stays owned by the source until the destroy
        // notify runs. The channel does not take ownership of the fd.
        let id = unsafe {
            let channel = ffi::g_io_channel_unix_new(self.read.as_raw_fd());
            let id = ffi::g_io_add_watch_full(
                channel,
                glib::Priority::DEFAULT.into_glib(),
                ffi::G_IO_IN,
                Some(watch_trampoline),
                raw as ffi::gpointer,
                Some(watch_destroy),
            );
            // The source holds its own reference to the channel.
            ffi::g_io_channel_unref(channel);
            id
        };
        (id != 0).then_some(Watch { id })
    }
}

/// Removes the fd source when dropped.
pub(crate) struct Watch {
    id: u32,
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: `id` was returned by `g_unix_fd_add_full` and is still
        // registered because `Watch` is the only owner.
        unsafe {
            ffi::g_source_remove(self.id);
        }
    }
}

unsafe extern "C" fn watch_trampoline(
    _channel: *mut ffi::GIOChannel,
    _condition: ffi::GIOCondition,
    data: ffi::gpointer,
) -> ffi::gboolean {
    // SAFETY: `data` is the `Box<Callback>` created in `Wakeup::watch` and
    // released only by `watch_destroy`.
    let callback = unsafe { &mut *(data as *mut Box<dyn FnMut() -> bool>) };
    if callback() { 1 } else { 0 }
}

unsafe extern "C" fn watch_destroy(data: ffi::gpointer) {
    if data.is_null() {
        return;
    }
    // SAFETY: allocated with `Box::into_raw` in `Wakeup::watch`.
    drop(unsafe { Box::from_raw(data as *mut Box<dyn FnMut() -> bool>) });
}

/// Writes one wakeup byte to a pipe write end. Safe to call from any thread.
pub(crate) fn write_byte(fd: RawFd) {
    let byte = 1u8;
    // SAFETY: the descriptor belongs to a live pipe and is non-blocking.
    unsafe {
        libc::write(fd, (&byte as *const u8).cast(), 1);
    }
}

/// Reads and discards everything currently in the pipe.
fn drain(fd: RawFd) {
    let mut buffer = [0u8; 64];
    loop {
        // SAFETY: valid non-blocking read end; the buffer is large enough.
        let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if read <= 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_and_clear_roundtrip_is_non_blocking() {
        let wakeup = Wakeup::new().expect("pipe");
        write_byte(wakeup.writer().as_raw_fd());
        write_byte(wakeup.writer().as_raw_fd());
        // Draining twice must never block, even with no bytes left.
        wakeup.clear();
        wakeup.clear();
        let writer = wakeup.writer();
        write_byte(writer.as_raw_fd());
        wakeup.clear();
    }
}
