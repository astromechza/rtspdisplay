use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use futures::StreamExt;
use crate::decoder::Decoder;
use retina::client::{InitialTimestampPolicy, PlayOptions, Session, SessionGroup, SessionOptions, SetupOptions, TcpTransportOptions, Transport};
use retina::codec::{CodecItem, FrameFormat};
use std::num::NonZeroU32;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use url::Url;

use crate::frame::{self, LatestFrame};
use crate::state::StreamStatus;

const WATCHDOG_SECS: u64 = 60;

pub async fn run_stream_loop<R: Runtime>(handle: AppHandle<R>, url: String, insecure: bool, max_fps: f64) {
    let min_frame_interval = Duration::from_secs_f64(1.0 / max_fps);
    tracing::info!("Display rate cap: {:.1} fps (interval {:.1}ms)", max_fps, min_frame_interval.as_secs_f64() * 1000.0);
    if insecure {
        // retina does not currently expose a TLS config knob on SessionOptions.
        // For rtsps:// with self-signed certs, add the cert to the system trust store,
        // or use rtsp:// on the plain port instead.
        tracing::warn!(
            "--insecure flag set: TLS certificate verification cannot be disabled at the \
             session level. If connecting to rtsps:// fails, use rtsp:// or add the \
             server certificate to your system trust store."
        );
    }

    let group = Arc::new(SessionGroup::default());
    let mut attempt: u32 = 0;
    // Set after the first clean session; suppresses the "Connecting" overlay flash
    // on burst-mode reconnects so the last decoded frame stays visible.
    let mut ever_streamed = false;

    loop {
        // Always wait for any stale RTSP session to finish tearing down before
        // reconnecting. Cameras (including Ubiquiti Protect) can reject a new
        // connection if the previous one hasn't fully torn down yet.
        let stale = group.stale_sessions();
        if stale.num_sessions > 0 {
            tracing::debug!("Waiting for {} stale session(s) to tear down", stale.num_sessions);
            group.await_stale_sessions(&stale).await;
        }

        if attempt > 0 {
            // Exponential backoff: 1s, 2s, 4s, 8s, … capped at 60s
            let delay_secs = (1u64 << (attempt - 1).min(6)).min(60);
            emit_status(&handle, StreamStatus::Waiting { attempt, delay_secs });
            tracing::info!("Waiting {}s before reconnect (attempt {})", delay_secs, attempt);
            tokio::time::sleep(Duration::from_secs(delay_secs)).await;
        }

        // Show connection attempt — always includes the attempt number so the
        // user can see progress during retries (attempt 0 = first connect).
        if !ever_streamed || attempt > 0 {
            emit_status(&handle, StreamStatus::Connecting { attempt });
        }
        tracing::info!("Connecting to {} (attempt {})", url, attempt + 1);

        match run_single_session(&handle, &url, &group, min_frame_interval).await {
            Ok(true) => {
                // Server sent a clean TEARDOWN (normal for Ubiquiti Protect "burst mode").
                // The last decoded frame is still displayed; reconnect immediately to fetch
                // the next keyframe without showing a stale error or a long backoff delay.
                tracing::debug!("Session ended cleanly — reconnecting immediately");
                ever_streamed = true;
                attempt = 0;
            }
            Ok(false) => {
                tracing::warn!("Stream watchdog expired (no frames for {}s)", WATCHDOG_SECS);
                // Soft reset: start backoff from 1s rather than 0, to avoid instant hammer
                attempt = 1;
            }
            Err(e) => {
                let msg = format!("{e:#}");
                tracing::error!("Stream error: {}", msg);
                // Show the error in the UI before entering the reconnect delay
                emit_status(&handle, StreamStatus::Error { message: msg });
                attempt += 1;
            }
        }
    }
}

async fn run_single_session<R: Runtime>(
    handle: &AppHandle<R>,
    url: &str,
    group: &Arc<SessionGroup>,
    min_frame_interval: Duration,
) -> Result<bool> {
    let parsed = Url::parse(url)?;

    let opts = SessionOptions::default()
        .session_group(group.clone())
        .user_agent("rtspdisplay/0.1".into());

    let mut session = Session::describe(parsed, opts).await?;

    // Log every stream in the SDP to help diagnose codec/index mismatches
    for (i, s) in session.streams().iter().enumerate() {
        tracing::info!(
            "SDP stream {}: media={} encoding={} params={:?}",
            i,
            s.media(),
            s.encoding_name(),
            s.parameters().map(|p| format!("{p:?}")).as_deref().unwrap_or("none"),
        );
    }

    // Find the first H.264 video track in the SDP.
    // encoding_name() reflects the rtpmap value, which is "H264" per IANA; compare
    // case-insensitively to handle any non-conforming cameras.
    let idx = session
        .streams()
        .iter()
        .position(|s| s.media() == "video" && s.encoding_name().eq_ignore_ascii_case("h264"))
        .ok_or_else(|| anyhow!("no H.264 video stream found in SDP"))?;

    tracing::info!("Selected stream index {} for H.264 video", idx);

    // Some cameras (Ubiquiti Protect) only sustain continuous streaming when
    // all streams are set up — setting up video only causes a quick burst+close.
    // Collect audio indices first (can't borrow streams() and call setup() simultaneously).
    let audio_indices: Vec<(usize, String)> = session
        .streams()
        .iter()
        .enumerate()
        .filter(|(_, s)| s.media() == "audio" && s.parameters().is_some())
        .map(|(i, s)| (i, s.encoding_name().to_owned()))
        .collect();

    for (i, enc) in audio_indices {
        tracing::debug!("Setting up audio stream {} ({})", i, enc);
        session
            .setup(i, SetupOptions::default()
                .transport(Transport::Tcp(TcpTransportOptions::default())))
            .await?;
    }

    // Use TCP interleaved transport. UDP is retina's default but Ubiquiti Protect
    // (and many cameras behind NAT/firewalls) only sustain continuous streams over TCP.
    session
        .setup(idx, SetupOptions::default()
            .transport(Transport::Tcp(TcpTransportOptions::default()))
            .frame_format(FrameFormat::SIMPLE))
        .await?;

    tracing::info!("SETUP complete, sending PLAY");

    let playing = session
        .play(
            PlayOptions::default()
                // Ubiquiti Protect cameras sometimes start streams at timestamp=0
                // then immediately jump to a large monotonic clock value. Ignoring
                // the initial timestamp avoids that being treated as an error.
                .initial_timestamp(InitialTimestampPolicy::Ignore)
                // Allow up to 30s timestamp jumps (handles Ubiquiti monotonic clock behavior)
                .enforce_timestamps_with_max_jump_secs(NonZeroU32::new(30).unwrap()),
        )
        .await?;

    tracing::info!("PLAY started, waiting for frames");
    let mut demuxed = playing.demuxed()?;

    emit_status(handle, StreamStatus::Streaming);

    // Allow first frame immediately
    let mut last_emitted = Instant::now()
        .checked_sub(min_frame_interval)
        .unwrap_or_else(Instant::now);
    let mut items_received: u64 = 0;

    // We don't pre-allocate a decoder here. Instead, a fresh Decoder is created on each
    // IDR frame. This is critical because:
    //   1. FrameFormat::SIMPLE prepends SPS+PPS to each IDR, so the IDR frame itself
    //      fully initialises the decoder — no separate priming is needed.
    //   2. Any P-frames that arrive before the first IDR (buffered by the server)
    //      cannot be decoded without a reference frame and must be skipped.
    //   3. If a previous IDR decode attempt failed and left the decoder in a bad state,
    //      creating a fresh decoder on the next IDR guarantees a clean restart.
    let mut decoder: Option<Decoder> = None;

    loop {
        let item =
            tokio::time::timeout(Duration::from_secs(WATCHDOG_SECS), demuxed.next()).await;

        match item {
            Err(_elapsed) => {
                // No frame received within the watchdog window — trigger reconnect
                return Ok(false);
            }
            Ok(None) => {
                // Server sent a clean TEARDOWN. This is normal for cameras (e.g. Ubiquiti
                // Protect) that use burst-mode RTSP: they push one keyframe cycle and
                // close. Return Ok(true) so the caller reconnects immediately.
                tracing::debug!("Stream ended cleanly after {} items", items_received);
                return Ok(true);
            }
            Ok(Some(Err(e))) => {
                return Err(anyhow!("stream error after {} items: {e:#}", items_received));
            }
            Ok(Some(Ok(CodecItem::VideoFrame(frame)))) => {
                items_received += 1;
                let is_idr = frame.is_random_access_point();
                let data = frame.data();
                tracing::debug!(
                    "VideoFrame #{}: idr={} len={} hdr={:02x?}",
                    items_received,
                    is_idr,
                    data.len(),
                    &data[..data.len().min(8)],
                );

                if is_idr {
                    // Create a fresh decoder for every IDR. FrameFormat::SIMPLE ensures the
                    // IDR frame data already contains [SPS][PPS][IDR-slice] in Annex-B
                    // format, so the new decoder is fully initialised by a single decode call.
                    tracing::debug!("IDR frame — creating fresh decoder");
                    decoder = Some(Decoder::new()?);
                } else if decoder.is_none() {
                    // P-frame before we have seen any IDR — can't decode without a reference.
                    tracing::debug!("Skipping P-frame before first IDR");
                    continue;
                }

                // Always decode every frame to keep the H.264 reference chain intact.
                // Only encode+emit at the display rate cap (~15 fps).
                let should_display = last_emitted.elapsed() >= min_frame_interval;
                match process_frame(handle, &mut decoder, data, should_display) {
                    Ok(emitted) => {
                        if emitted {
                            last_emitted = Instant::now();
                        } else {
                            tracing::debug!("process_frame ok but no YUV output (idr={})", is_idr);
                        }
                    }
                    Err(e) => {
                        // Hard error that process_frame couldn't recover from.
                        // Decoder has already been set to None inside process_frame.
                        tracing::warn!("Frame processing error (idr={}): {}", is_idr, e);
                    }
                }
            }
            Ok(Some(Ok(other))) => {
                items_received += 1;
                // Audio frames, RTCP packets, etc. — log at trace level for diagnostics
                tracing::trace!("Received non-video item: {:?}", other);
            }
        }
    }
}

/// Decode an H.264 Annex-B frame and, if it is due for display, hand it to the
/// frontend via the `frame://` slot.
/// Returns Ok(true) if a frame was emitted, Ok(false) if the decoder produced
/// no output for this input (normal for SPS/PPS-only packets) or display was skipped.
fn process_frame<R: Runtime>(
    handle: &AppHandle<R>,
    decoder: &mut Option<Decoder>,
    data: &[u8],
    should_display: bool,
) -> Result<bool> {
    let dec = decoder.as_mut().expect("decoder is Some when process_frame is called");

    let t0 = Instant::now();
    let frame = match dec.decode(data)? {
        Some(f) => {
            if f.state != 0 {
                tracing::debug!("Decoded with state={:#06x} (error-concealed)", f.state);
            }
            f
        }
        None => return Ok(false),
    };
    let decode_ms = t0.elapsed().as_secs_f64() * 1000.0;

    if !should_display {
        tracing::debug!("decode={:.1}ms (skipped display)", decode_ms);
        return Ok(false);
    }

    let t1 = Instant::now();
    let payload = frame::encode(&frame);
    let pack_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let bytes = payload.len();

    handle.state::<LatestFrame>().store(payload);
    handle.emit(frame::READY_EVENT, ())?;

    tracing::debug!(
        "{}x{} decode={:.1}ms pack={:.1}ms ({} bytes) total={:.1}ms",
        frame.width(),
        frame.height(),
        decode_ms,
        pack_ms,
        bytes,
        t0.elapsed().as_secs_f64() * 1000.0,
    );

    Ok(true)
}

fn emit_status<R: Runtime>(handle: &AppHandle<R>, status: StreamStatus) {
    if let Err(e) = handle.emit("status", &status) {
        tracing::warn!("Failed to emit status event: {}", e);
    }
}
