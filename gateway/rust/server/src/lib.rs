//! Word counter MCP server.
//!
//! JSON-RPC messages stay on stdout. Logs and panics stay on stderr.

pub mod grants;
pub mod pins;
pub mod server;
pub mod tools;

pub use gateway_core::errors;
pub use server::Gateway;
