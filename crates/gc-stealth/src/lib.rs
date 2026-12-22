//! Stealth hardening (CLAUDE.md §5): WebRTC leak policy and geo-sync locale data.

pub mod geo;
pub mod webrtc;

pub use webrtc::WebRtcPolicy;
