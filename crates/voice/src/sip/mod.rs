//! Pure sans-I/O SIP/2.0 signaling core (parsing, digest auth, DNS SRV, STUN, and client FSM).

pub mod auth;
pub mod dns;
pub mod fsm;
pub mod message;
pub mod stun;
