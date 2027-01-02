//! Pluggable hardware/media offload boundary for `dot1os-voice`.
//!
//! Signaling and TR-104 management talk only through this trait so a future
//! hardware DSP/SLIC driver or software RTP engine can plug in without changing
//! the SIP state machine or data model.

/// Hardware state of one FXS port reported by a [`VoiceBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FxsPort {
    pub alias: String,
    pub name: String,
    pub enable: bool,
    pub status: FxsPortStatus,
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxsPortStatus {
    Up,
    Error,
    Testing,
    Disabled,
}

/// RTP statistics for one `CallControl.Line.{i}.` row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RtpStats {
    pub packets_received: u32,
    pub packets_sent: u32,
    pub packets_lost: u32,
    pub bytes_sent: u32,
    pub bytes_received: u32,
}

/// Backend providing physical FXS discovery and media statistics.
pub trait VoiceBackend {
    fn fxs_ports(&self) -> Vec<FxsPort>;
    fn rtp_stats(&self, line_row: &str) -> RtpStats;
}

/// Signaling-only backend used when no open SLIC/DSP driver is present.
#[derive(Debug, Default)]
pub struct NullBackend;

impl VoiceBackend for NullBackend {
    fn fxs_ports(&self) -> Vec<FxsPort> {
        Vec::new()
    }

    fn rtp_stats(&self, _line_row: &str) -> RtpStats {
        RtpStats::default()
    }
}
