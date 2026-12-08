# rtspdisplay

A lightweight desktop application that streams live RTSP video from IP cameras (tested with Ubiquiti Protect) and displays it in a native window. Built with [Tauri v2](https://v2.tauri.app/) — a Rust backend handles RTSP streaming and H.264 decoding, while a minimal HTML/JS frontend renders the video frames.

## Architecture

```
Camera (RTSP)
  ↓  TCP interleaved transport
Retina (Rust RTSP client)
  ↓  H.264 Annex-B NAL units
OpenH264 decoder (via openh264-sys2)
  ↓  YUV 4:2:0 planes
Packed I420 frame in a latest-frame slot ("frame-ready" event)
  ↓  raw bytes via fetch("frame://localhost/latest")
Frontend <canvas>: WebGL shader does BT.601 YUV→RGB, compositor scales
```

### Rust backend (`src-tauri/`)

The backend is a Tauri v2 application that manages an RTSP session and decodes video:

| Module | Purpose |
|---|---|
| `main.rs` | CLI parsing (`[--insecure] [--fps N] <url>`), Tauri app setup, `frame://` scheme registration, spawns the async stream loop |
| `stream.rs` | RTSP session management with automatic reconnection (exponential backoff), frame decoding, and frame hand-off |
| `frame.rs` | Latest-frame slot, I420 wire format, and the `frame://` URI scheme response |
| `decoder.rs` | Custom OpenH264 wrapper using `openh264-sys2` raw C bindings with `ERROR_CON_FRAME_COPY` error concealment enabled |
| `state.rs` | `StreamStatus` enum shared between backend and frontend via Serde |

Key dependencies:

- **retina** — RTSP protocol client with TCP interleaved transport
- **openh264-sys2** — H.264 decoder (bundles OpenH264 C source via `source` feature)
- **tokio** — async runtime for the streaming loop

### Frontend (`src/`)

A minimal static frontend with no build step or npm dependencies:

| File | Purpose |
|---|---|
| `index.html` | Single `<canvas>` for video display + `<div>` overlay for status messages |
| `main.js` | Listens for Tauri IPC events (`frame-ready`, `status`, `stats`), fetches frames, updates the DOM |
| `yuv.js` | Draws I420 frames on the canvas: WebGL YUV→RGB shader, with a canvas 2D fallback |
| `style.css` | Fullscreen layout with `object-fit: contain`, colour-coded status overlay |

The frontend receives two event types from the backend:

- **`frame-ready`** — no payload; a new frame is waiting at `frame://localhost/latest` (raw I420 with an 8-byte width/height header, 204 if already taken). Frames that arrive while the frontend is busy replace the waiting one, so nothing queues up.
- **`status`** — connection state (`Connecting`, `Streaming`, `Reconnecting`, `Error`) displayed as a colour-coded overlay

### How they connect

Tauri v2 serves the static frontend files (configured via `frontendDist` in `tauri.conf.json`) and injects `window.__TAURI__` for IPC. The backend emits events via `handle.emit()` and the frontend subscribes with `window.__TAURI__.event.listen()`. There are no command-style RPCs — all communication is event-driven from backend to frontend.

## Building and running

### Prerequisites

- Rust toolchain (latest stable)
- Platform dependencies for Tauri v2 — see [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

### Development

```bash
cd src-tauri
cargo run -- rtsp://user:pass@camera-ip/stream
```

Set `RUST_LOG` for diagnostics:

```bash
RUST_LOG=debug cargo run -- rtsp://user:pass@camera-ip/stream
```

### Production build

```bash
cd src-tauri
cargo build --release
```

The binary is self-contained — no separate frontend build step is needed since Tauri embeds the static files from `src/`.

### Releases (arm64 Debian package)

`.github/workflows/release.yml` builds `rtspdisplay_<version>_arm64.deb` on a GitHub arm64 runner inside a `debian:trixie` container (matching Raspberry Pi OS trixie libraries), using Tauri's deb bundler. The package installs `/usr/bin/rtspdisplay` and depends on the webkit2gtk-4.1/GTK3 runtime.

To release, bump `version` in `src-tauri/Cargo.toml` (the single source of the version), then push a matching tag:

```bash
git tag v0.1.0 && git push origin v0.1.0
```

The tag must match the crate version or the workflow fails. The release gets `rtspdisplay_<version>_arm64.deb` and `SHA256SUMS`. Pull requests and manual dispatches build the same files and upload them as a workflow artifact without publishing.

## Design decisions

- **TCP transport**: UDP is retina's default, but TCP interleaved is used for NAT/firewall compatibility and because Ubiquiti Protect cameras require it for continuous streaming.
- **All streams setup**: Audio streams are set up alongside video even though audio is not used. Some cameras (Ubiquiti Protect) only sustain continuous streaming when all SDP streams are active.
- **Fresh decoder per IDR**: A new decoder is created on each IDR frame. `FrameFormat::SIMPLE` prepends SPS+PPS to each IDR, so the decoder is fully initialised in a single decode call. This also recovers cleanly from any prior decode errors.
- **Error concealment**: The high-level `openh264` Rust crate doesn't expose error concealment configuration. A custom wrapper around `openh264-sys2` enables `ERROR_CON_FRAME_COPY`, which copies the previous frame on decode errors instead of breaking the H.264 reference chain.
- **Display rate limiting**: All frames are decoded to maintain the reference chain, but only `--fps` (default 15) frames per second are handed to the frontend.
- **Raw frames, GPU conversion**: Frames cross to the webview as raw I420 bytes over a custom URI scheme rather than JPEG/base64 events, and the YUV→RGB conversion and scaling happen in a WebGL shader. This avoids JPEG encode, base64, JSON IPC, and JPEG decode on every frame, which dominated CPU on a Raspberry Pi. The stats overlay shows which renderer is active (`WebGL: <GPU>` or `2D (no WebGL)`).
- **Burst-mode reconnection**: Ubiquiti Protect cameras use burst-mode RTSP (send one keyframe cycle, then TEARDOWN). The reconnection logic detects clean teardowns and reconnects immediately without backoff or "Connecting" overlay flashes.
