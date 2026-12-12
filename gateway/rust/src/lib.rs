//! Word counter MCP server.
//!
//! JSON-RPC messages stay on stdout. Logs and panics stay on stderr.

pub mod errors;
pub mod evals;
pub mod fsutil;
pub mod grants;
pub mod jsonutil;
pub mod pins;
pub mod server;
pub mod tools;

pub use pins::default_pins_path;
pub use server::Gateway;
