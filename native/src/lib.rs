//! Shared Nexus library surface. Only modules the supervisor binary
//! must own live here; the engine stays in the main binary. First
//! resident: `state_integrity`, so the supervisor (separate-UID
//! deployment target) compiles the same dispatch guard the engine
//! will call, instead of a copy that can drift.
pub mod state_integrity;
