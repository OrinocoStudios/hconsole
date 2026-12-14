//! Global configuration, read from `~/.config/orinoco-term/config.toml`.

use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    #[default]
    Claude,
    Codex,
    Grok,
}

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub agent: AgentConfig,
    pub skills: SkillsConfig,
    pub harness: HarnessConfig,
    pub mcps: McpsConfig,
}

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    pub default: Agent,
}

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkillsConfig {
    /// Skill names that are discovered but never handed to an agent.
    pub disabled: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HarnessConfig {
    /// File whose text opens every session's system prompt.
    pub preamble: Option<PathBuf>,
}

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpsConfig {
    /// MCP servers (and Grok plugins) an agent may start; every other one
    /// the user has configured stays off, saving tokens and memory.
    pub enabled: Vec<String>,
}

impl Config {
    pub fn from_toml(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        let config = Config::from_toml("").unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(config.agent.default, Agent::Claude);
    }

    #[test]
    fn reads_every_section() {
        let config = Config::from_toml(
            r#"
            [agent]
            default = "grok"
            [skills]
            disabled = ["hyperframes", "caveman"]
            [harness]
            preamble = "/tmp/preamble.md"
            [mcps]
            enabled = ["obsidian"]
            "#,
        )
        .unwrap();
        assert_eq!(config.agent.default, Agent::Grok);
        assert_eq!(config.skills.disabled, ["hyperframes", "caveman"]);
        assert_eq!(
            config.harness.preamble,
            Some(PathBuf::from("/tmp/preamble.md"))
        );
        assert_eq!(config.mcps.enabled, ["obsidian"]);
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(Config::from_toml("[skills]\ndisabeld = []").is_err());
    }
}
