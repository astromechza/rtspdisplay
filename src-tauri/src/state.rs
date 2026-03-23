use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data")]
pub enum StreamStatus {
    Connecting,
    Streaming,
    Reconnecting { attempt: u32, delay_secs: u64 },
    Error { message: String },
}
