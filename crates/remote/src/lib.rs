//! Remote tools for an agent whose session runs on another host: an MCP
//! server (`orinoco-remote`) that reads, writes and runs commands there over
//! the user's own `ssh`, so the agent and its login stay on this machine.
//! `harness::launch` builds its entry for the agent.

pub mod exec;
pub mod mcp;
pub mod tools;
