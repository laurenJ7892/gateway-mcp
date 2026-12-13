//! Shared gateway types.
//!
//! Errors, canonical JSON, tool definitions, pin hashes, and the grant store.
//! The server gates stay in `gateway-server`.

pub mod errors;
pub mod fsutil;
pub mod grants;
pub mod jsonutil;
pub mod pins;
pub mod tools;

pub use jsonutil::canonical;
