#![forbid(unsafe_code)]
//! Zero-dependency TR-369 (USP 1.3) Unix Domain Socket client, TLV framing,
//! and minimal protobuf wire codec.

pub mod client;
pub mod pb;
pub mod uds;

pub use client::*;
