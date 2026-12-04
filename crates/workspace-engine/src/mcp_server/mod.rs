//! Server half of the [Model Context Protocol](https://modelcontextprotocol.io),
//! the mirror image of [`crate::mcp`] (spec 52).
//!
//! The protocol layer is deliberately tool-agnostic: it speaks JSON-RPC 2.0
//! over stdio and asks a [`ToolHandler`] what to list and how to run a call.
//! Which tools exist, what narrows them, and what they read belongs to the
//! handler, so this module cannot widen the exposed set by itself.
//!
//! Scope is the same as the client half plus the two server-only tools: no
//! resources, prompts, sampling, roots or elicitation, no HTTP listener, and
//! the server never sends a request to the client.

pub mod catalogue;
pub mod protocol;
mod server_tools;

pub use catalogue::{ServerHandler, ToolCatalogue};
pub use protocol::{
    CallOutcome, MAX_LINE_BYTES, PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS, ServedTool,
    ToolHandler, serve,
};
