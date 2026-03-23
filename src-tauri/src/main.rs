mod decoder;
mod state;
mod stream;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let mut args = std::env::args().skip(1).peekable();

    let insecure = args.peek().map(|a| a == "--insecure").unwrap_or(false);
    if insecure {
        args.next();
    }

    let url = args.next().unwrap_or_else(|| {
        eprintln!("Usage: rtspdisplay [--insecure] <rtsp[s]://host/path>");
        eprintln!();
        eprintln!("  --insecure   Skip TLS certificate verification (rtsps:// with self-signed certs)");
        std::process::exit(1);
    });

    tauri::Builder::default()
        .setup(move |app| {
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(stream::run_stream_loop(handle, url, insecure));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to run rtspdisplay");
}
