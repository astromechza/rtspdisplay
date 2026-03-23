use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data")]
pub enum StreamStatus {
    /// Connecting or reconnecting to the RTSP stream.
    Connecting { attempt: u32 },
    Streaming,
    /// Waiting before the next reconnection attempt.
    Waiting { attempt: u32, delay_secs: u64 },
    Error { message: String },
}
