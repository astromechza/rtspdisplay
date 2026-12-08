# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Changed

- Frames now reach the webview as raw I420 bytes over a `frame://` URI scheme and are drawn on a `<canvas>` by a WebGL YUV→RGB shader (canvas 2D fallback), replacing JPEG encode → base64 → `frame` event → `<img>`. Cuts per-frame CPU in both the app and WebKit. Only the newest undelivered frame is kept, so a busy webview drops frames instead of queueing them.
- Stats overlay shows the active renderer.

### Removed

- `turbojpeg` and `base64` dependencies.

## [0.1.0] - 2026-03-23

### Added

- Initial Tauri v2 desktop application for live RTSP video display.
- RTSP streaming via `retina` with TCP interleaved transport.
- H.264 decoding using custom `openh264-sys2` wrapper with `ERROR_CON_FRAME_COPY` error concealment — fixes `dsOutOfMemory` (0x4000) decode failures on P-frames from Ubiquiti Protect cameras.
- Automatic reconnection with exponential backoff (1s–60s), including immediate reconnect for burst-mode camera teardowns.
- Static HTML/JS/CSS frontend with colour-coded connection status overlay.
- Display rate limiting (~15 fps) to reduce CPU load while decoding all frames for reference chain integrity.
- Multi-stream SDP setup (video + audio) to maintain continuous streaming on Ubiquiti Protect cameras.
- Structured logging via `tracing` with `RUST_LOG` environment variable support.
