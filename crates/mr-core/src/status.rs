//! Figures about the whole session. Ported from upstream's `sessionstatus.h` and `cachestatus.h`.

/// Bytes per second, with all that is not payload. The overhead is that of TCP and IP.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrafficRates {
    pub download: i64,
    pub upload: i64,
    pub overhead_download: i64,
    pub overhead_upload: i64,
    pub dht_download: i64,
    pub dht_upload: i64,
    pub tracker_download: i64,
    pub tracker_upload: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionStatus {
    pub is_listening: bool,
    pub has_incoming_connections: bool,
    pub is_paused: bool,
    pub is_queueing: bool,
    pub refresh_interval_ms: u64,

    /// Bytes per second. 0 means no limit. These are the limits in force, alternative or not.
    pub download_limit: i32,
    pub upload_limit: i32,
    pub uses_alternative_limits: bool,

    pub payload_download_rate: i64,
    pub payload_upload_rate: i64,
    pub rates: TrafficRates,
    pub total_payload_download: i64,
    pub total_payload_upload: i64,
    pub total_wasted: i64,
    pub all_time_download: i64,
    pub all_time_upload: i64,

    pub dht_nodes: i64,
    pub peers: i64,
    pub queued_tracker_announces: i64,
    pub disk_read_queue: i64,
    pub disk_write_queue: i64,
    pub used_buffers: i64,
    pub queued_jobs: i64,
    pub average_job_time: i64,
    pub queued_bytes: i64,
    pub request_latency: i64,

    /// Empty until a peer or tracker told us.
    pub external_ipv4: String,
    pub external_ipv6: String,
    /// In the default save path. -1 until it was measured.
    pub free_disk_space: i64,
}
