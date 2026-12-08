mod decoder;
mod frame;
mod state;
mod stats;
mod stream;

use clap::Parser;
use tauri::Manager;

/// RTSP video display — streams H.264 video from an RTSP camera and displays it
/// in a native desktop window.
#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// RTSP stream URL (e.g. rtsp://host/path or rtsps://host/path)
    url: String,

    /// Maximum display framerate. All frames are decoded to maintain the H.264
    /// reference chain, but only this many per second are sent to the frontend.
    #[arg(long, default_value_t = 15.0, value_parser = parse_fps)]
    fps: f64,

    /// Skip TLS certificate verification (for rtsps:// with self-signed certs).
    /// Note: retina does not currently support this at the session level; use
    /// rtsp:// or add the server certificate to your system trust store instead.
    #[arg(long)]
    insecure: bool,
}

fn parse_fps(s: &str) -> Result<f64, String> {
    let v: f64 = s.parse().map_err(|e| format!("{e}"))?;
    if v <= 0.0 {
        return Err("must be greater than 0".into());
    }
    Ok(v)
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args = Args::parse();

    tauri::Builder::default()
        .manage(frame::LatestFrame::default())
        .register_uri_scheme_protocol(frame::SCHEME, |ctx, _request| {
            frame::response(ctx.app_handle().state::<frame::LatestFrame>().take())
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            stats::spawn_stats_emitter(handle.clone());
            tauri::async_runtime::spawn(stream::run_stream_loop(
                handle,
                args.url,
                args.insecure,
                args.fps,
            ));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to run rtspdisplay");
}
