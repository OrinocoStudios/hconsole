//! ACP client: talks JSON-RPC over stdio to an agent adapter
//! (`claude-agent-acp`, `codex-acp`, `grok agent stdio`), and hands a
//! session to the next profile when the active one runs out of quota.

pub mod driver;
pub mod past;
pub mod rpc;
pub mod team;
