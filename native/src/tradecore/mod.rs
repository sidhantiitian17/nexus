//! Deterministic trading core. Standard library only: no I/O, no clock, no
//! floats, no model calls, so every rule here is testable on its own:
//! `rustc --edition 2021 --test native/src/tradecore/mod.rs -o /tmp/tc && /tmp/tc`
//! JSON, files, hashing and networking live in the callers.
//! Paper trading only: nothing here can reach a venue.

#![allow(dead_code)]

pub mod alloc;
pub mod calc;
pub mod exec;
pub mod floor;
pub mod grant;
pub mod replay;
pub mod types;
