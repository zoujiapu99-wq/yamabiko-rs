//! A Rust implementation of the tsubasa wire protocol (PROTOCOL.md v1,
//! tsubasa 1.0.0-rc.3).  M1: session layer (handshake, data packets, replay
//! window) and the inner frame codec.

pub mod chnroute;
pub mod countries;
pub mod crypto;
pub mod fetch;
pub mod direct;
pub mod frame;
pub mod hybrid;
pub mod mimic;
pub mod names;
pub mod probe;
pub mod rules;
pub mod netstack;
pub mod stream;
pub mod tunnel;

pub use crypto::{
    derive_psk, Error, Initiator, Packet, ReplayWindow, Responder, Session, Verdict, CAPABILITIES,
    CAP_CARRY, CAP_DATAGRAM, CAP_PQ, CAP_STREAM,
};
pub use frame::Frame;
pub use hybrid::HybridInitiator;

mod rule_index;
pub mod config;
pub mod engine;

pub mod simulation;

pub mod resources;
