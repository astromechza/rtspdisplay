# AGENTS.md — Development guidance for rtspdisplay

## Project overview

Tauri v2 desktop app that displays live RTSP video. Rust backend handles RTSP streaming and H.264 decoding; static HTML/JS frontend renders frames received via Tauri IPC events.

## Repository layout

```
src/                    # Frontend — static HTML/JS/CSS, no build step
src-tauri/              # Rust backend — Tauri v2 app
  src/main.rs           # CLI entry point, Tauri setup
  src/stream.rs         # RTSP session loop, frame processing, reconnection
  src/decoder.rs        # OpenH264 wrapper (openh264-sys2 raw C bindings)
  src/state.rs          # StreamStatus enum (shared with frontend via Serde)
  Cargo.toml            # Dependencies
  tauri.conf.json       # Tauri window/build configuration
```

## Build and test

```bash
cd src-tauri
cargo check            # Type check
cargo build            # Debug build
cargo build --release  # Release build
cargo run -- <url>     # Run with RTSP URL
```

There is no separate frontend build step. Tauri embeds the static files from `src/`.

Set `RUST_LOG=debug` or `RUST_LOG=rtspdisplay=debug` for diagnostic output.

## Code conventions

- **Rust edition**: 2021
- **Error handling**: Use `anyhow::Result` for application-level errors. Keep error messages descriptive.
- **Logging**: Use `tracing` macros (`tracing::info!`, `tracing::debug!`, etc.). Frame-level diagnostics go at `debug`; per-item noise at `trace`.
- **Commit messages**: Prefix with `fix:`, `feat:`, or `chore:`.
- **Testing**: The project is primarily integration-tested against real cameras. Unit tests are welcome for pure logic (YUV conversion, backoff calculations) but don't test trivial wrappers.

## Architecture notes

### Backend data flow

1. `stream::run_stream_loop` — outer reconnection loop with exponential backoff
2. `stream::run_single_session` — establishes RTSP session, iterates demuxed frames
3. `stream::process_frame` — decodes H.264, packs I420 into the `frame::LatestFrame` slot, emits `frame-ready`
4. `decoder::Decoder` — thin wrapper over OpenH264 C API with error concealment

### Frontend

Pure vanilla JS — no framework, no bundler. Listens for Tauri IPC events:
- `"frame-ready"` → `fetch("frame://localhost/latest")` → raw I420 → `yuv.js` draws it on a `<canvas>` (WebGL, 2D fallback)
- `"status"` → connection state → colour-coded overlay

### Key design constraints

- **Error concealment is critical**: The `openh264` Rust crate doesn't expose `ERROR_CON_FRAME_COPY`. Our custom `decoder.rs` uses `openh264-sys2` raw bindings directly. Do not replace this with the high-level crate without ensuring error concealment is configurable.
- **All SDP streams must be set up**: Ubiquiti Protect cameras close the connection if only video is set up. Audio streams are set up even though audio data is discarded.
- **TCP transport required**: UDP causes issues behind NAT and with Ubiquiti cameras. Always use TCP interleaved.
- **Decode all frames, display selectively**: Every frame must be decoded to maintain the H.264 reference chain. Display rate is capped at ~15 fps to reduce CPU/IPC overhead.

### Unsafe code

`decoder.rs` contains `unsafe` blocks for FFI with the OpenH264 C library. When modifying:
- The `ISVCDecoder` pointer is a vtable pointer (`*const ISVCDecoderVtbl`). Dereference with care.
- `DecodedFrame` borrows memory owned by the decoder. The lifetime `'a` ties it to `&'a mut Decoder` — do not let a `DecodedFrame` outlive the next `decode()` call.
- The `Send` impl is safe only because the decoder is used from a single async task.

## Common tasks

### Adding a new IPC event

1. Define the payload type in `state.rs` with `#[derive(Serialize)]`
2. Emit from the backend with `handle.emit("event_name", &payload)`
3. Listen in `src/main.js` with `listen("event_name", callback)`

### Changing frame rate or colour conversion

- Frame rate cap: `--fps` CLI flag (default 15)
- YUV→RGB: full-range BT.601 coefficients in `src/yuv.js` (WebGL fragment shader and the 2D fallback)
- Frame wire format: `src-tauri/src/frame.rs` and `parseFrame` in `src/yuv.js` must agree

### Updating OpenH264

The OpenH264 C source is bundled via `openh264-sys2` with the `source` feature. Update the version in `Cargo.toml`. After updating, verify that `SDecodingParam`, `ERROR_CON_FRAME_COPY`, and the vtable layout in `ISVCDecoderVtbl` haven't changed.
