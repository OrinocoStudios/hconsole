//! The harness layer that sits in front of the agent CLIs: it picks the
//! skills, builds the preamble and says how to launch each agent over ACP.

pub mod codex_home;
pub mod grok_home;
pub mod handoff;
pub mod launch;
pub mod preamble;
pub mod relay;
pub mod skills;

pub mod home;
mod text;
