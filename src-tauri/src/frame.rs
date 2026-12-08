//! Hand-off of decoded frames to the frontend.
//!
//! The stream task stores the newest frame in [`LatestFrame`] and emits a tiny
//! `frame-ready` event. The frontend then fetches `frame://localhost/latest`,
//! which takes the frame out of the slot and returns it as raw bytes. A frame
//! that is replaced before the frontend fetches it is simply dropped, so a busy
//! webview never builds up a backlog.
//!
//! Body layout: `u32` LE width, `u32` LE height, then packed I420 planes
//! (Y: width×height, U and V: width/2 × height/2 each).

use std::sync::Mutex;

use tauri::http::{header, Response, StatusCode};

use crate::decoder::DecodedFrame;

/// URI scheme the frontend fetches frames from.
pub const SCHEME: &str = "frame";

/// Event emitted (with no payload) whenever a new frame is stored.
pub const READY_EVENT: &str = "frame-ready";

const HEADER_LEN: usize = 8;

/// Single-slot mailbox holding the newest undelivered frame.
#[derive(Default)]
pub struct LatestFrame(Mutex<Option<Vec<u8>>>);

impl LatestFrame {
    /// Replace any undelivered frame with `frame`.
    pub fn store(&self, frame: Vec<u8>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame);
    }

    /// Take the undelivered frame, if any.
    pub fn take(&self) -> Option<Vec<u8>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

/// Serialise a decoded frame into the wire format described in the module docs.
pub fn encode(frame: &DecodedFrame) -> Vec<u8> {
    let mut buf = Vec::with_capacity(HEADER_LEN + frame.i420_len());
    buf.extend_from_slice(&(frame.width() as u32).to_le_bytes());
    buf.extend_from_slice(&(frame.height() as u32).to_le_bytes());
    frame.write_i420(&mut buf);
    buf
}

/// Build the `frame://` response: 200 with the frame, or 204 if there is none.
pub fn response(frame: Option<Vec<u8>>) -> Response<Vec<u8>> {
    let builder = Response::builder()
        // The page is served from tauri://localhost, so this is a cross-origin fetch.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::CACHE_CONTROL, "no-store");
    let result = match frame {
        Some(body) => builder
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(body),
        None => builder.status(StatusCode::NO_CONTENT).body(Vec::new()),
    };
    result.expect("static response headers are valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_keeps_only_newest_frame() {
        let slot = LatestFrame::default();
        assert_eq!(slot.take(), None);
        slot.store(vec![1]);
        slot.store(vec![2]);
        assert_eq!(slot.take(), Some(vec![2]));
        assert_eq!(slot.take(), None);
    }

    #[test]
    fn response_status_reflects_slot() {
        let ok = response(Some(vec![1, 2, 3]));
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(ok.body(), &vec![1, 2, 3]);
        assert_eq!(ok.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");

        let empty = response(None);
        assert_eq!(empty.status(), StatusCode::NO_CONTENT);
        assert!(empty.body().is_empty());
    }
}
