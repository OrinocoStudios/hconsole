//! Global configuration, read from `~/.config/orinoco-term/config.toml`.

pub mod lang;

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    #[default]
    Claude,
    Codex,
    Grok,
}

impl Agent {
    pub const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Grok];

    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Grok => "grok",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub agent: AgentConfig,
    pub skills: SkillsConfig,
    pub harness: HarnessConfig,
    pub mcps: McpsConfig,
    /// Agent accounts the user can work with; empty means one per agent
    /// with its usual login.
    pub profiles: Vec<Profile>,
    pub relay: RelayConfig,
    pub ui: UiConfig,
}

/// How the window looks: the terminal font, used for blocks and the editor too.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    pub language: lang::Language,
    pub font: String,
    pub font_size: f32,
}

/// On every Mac; elsewhere the app brings its own copy.
pub const DEFAULT_FONT: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "DejaVu Sans Mono"
};

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            language: lang::Language::default(),
            font: DEFAULT_FONT.into(),
            font_size: 13.0,
        }
    }
}

impl UiConfig {
    pub const SIZES: std::ops::RangeInclusive<f32> = 9.0..=24.0;

    /// `font_size` brought into [`Self::SIZES`].
    pub fn size(&self) -> f32 {
        self.font_size
            .clamp(*Self::SIZES.start(), *Self::SIZES.end())
    }
}

/// One agent with one account: `home` is that account's config dir (for
/// Claude its `CLAUDE_CONFIG_DIR`, for Codex and Grok the dir holding
/// `auth.json`); none means the agent's usual one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub agent: Agent,
    #[serde(default)]
    pub home: Option<PathBuf>,
}

impl Profile {
    /// The agent with its usual account, named after the agent.
    pub fn of(agent: Agent) -> Self {
        Self {
            name: agent.name().into(),
            agent,
            home: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayConfig {
    /// Profile names to hand a session to, in turn, when one runs out of
    /// quota; empty means every profile, the default agent's first.
    pub order: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    pub default: Agent,
    /// Claude's permission mode: `default` asks before every write or
    /// command, `auto` lets a classifier approve the safe ones. Unset keeps
    /// the adapter's choice (`auto`).
    pub claude_mode: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkillsConfig {
    /// Skill names that are discovered but never handed to an agent.
    pub disabled: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HarnessConfig {
    /// File whose text opens every session's system prompt.
    pub preamble: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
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

    pub fn profiles(&self) -> Vec<Profile> {
        if self.profiles.is_empty() {
            return Agent::ALL.map(Profile::of).to_vec();
        }
        self.profiles.clone()
    }

    pub fn relay_order(&self) -> Vec<String> {
        if !self.relay.order.is_empty() {
            return self.relay.order.clone();
        }
        let mut profiles = self.profiles();
        profiles.sort_by_key(|p| p.agent != self.agent.default);
        profiles.into_iter().map(|p| p.name).collect()
    }

    /// The config with `~` in its paths meaning `user_home`.
    pub fn resolved(mut self, user_home: &Path) -> Self {
        for profile in &mut self.profiles {
            profile.home = profile.home.take().map(|home| expand(&home, user_home));
        }
        self.harness.preamble = self.harness.preamble.take().map(|p| expand(&p, user_home));
        self
    }

    /// What in the config does nothing: relay names without a profile, and
    /// profiles named twice (the first one wins).
    pub fn warnings(&self) -> Vec<String> {
        let profiles = self.profiles();
        let mut warnings = Vec::new();
        for (i, profile) in profiles.iter().enumerate() {
            if profiles[..i].iter().any(|p| p.name == profile.name) {
                warnings.push(say!(
                    "profile “{}” is repeated: the first one counts",
                    "perfil «{}» repetido: vale el primero",
                    profile.name
                ));
            }
        }
        if !UiConfig::SIZES.contains(&self.ui.font_size) {
            warnings.push(say!(
                "ui.font_size {} is outside {}–{}: using {}",
                "ui.font_size {} fuera de {}–{}: uso {}",
                self.ui.font_size,
                UiConfig::SIZES.start(),
                UiConfig::SIZES.end(),
                self.ui.size()
            ));
        }
        for name in &self.relay.order {
            if !profiles.iter().any(|p| &p.name == name) {
                warnings.push(say!(
                    "relay.order: “{name}” is not a profile",
                    "relay.order: «{name}» no es ningún perfil"
                ));
            }
        }
        warnings
    }

    /// The profiles in relay order; names in `relay.order` with no profile are skipped.
    pub fn ordered_profiles(&self) -> Vec<Profile> {
        let profiles = self.profiles();
        self.relay_order()
            .iter()
            .filter_map(|name| profiles.iter().find(|p| &p.name == name).cloned())
            .collect()
    }
}

/// `path` with a leading `~` meaning the user's home.
pub fn expand(path: &Path, user_home: &Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) => user_home.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_defaults_to_menlo_13() {
        let ui = Config::from_toml("").unwrap().ui;
        assert_eq!(ui.font, DEFAULT_FONT);
        assert_eq!(ui.size(), 13.0);
    }

    #[test]
    fn ui_reads_font_and_size() {
        let ui = Config::from_toml("[ui]\nfont = \"JetBrains Mono\"\nfont_size = 15\n")
            .unwrap()
            .ui;
        assert_eq!(ui.font, "JetBrains Mono");
        assert_eq!(ui.size(), 15.0);
    }

    #[test]
    fn a_size_out_of_range_is_clamped_and_warned() {
        let config = Config::from_toml("[ui]\nfont_size = 80\n").unwrap();
        assert_eq!(config.ui.size(), 24.0);
        assert!(config.warnings().iter().any(|w| w.contains("font_size")));
        let small = Config::from_toml("[ui]\nfont_size = 2\n").unwrap();
        assert_eq!(small.ui.size(), 9.0);
    }

    #[test]
    fn a_size_in_range_is_not_warned() {
        let config = Config::from_toml("[ui]\nfont_size = 14\n").unwrap();
        assert!(config.warnings().is_empty());
    }

    #[test]
    fn profiles_follow_the_relay_order() {
        let config = Config::from_toml(
            "[[profiles]]\nname = \"claude-2\"\nagent = \"claude\"\nhome = \"~/.claude-2\"\n\
             [[profiles]]\nname = \"codex\"\nagent = \"codex\"\n\
             [relay]\norder = [\"codex\", \"ghost\", \"claude-2\"]\n",
        )
        .unwrap();
        let names: Vec<String> = config
            .ordered_profiles()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["codex", "claude-2"]);
    }

    #[test]
    fn relay_names_without_a_profile_and_twice_named_profiles_are_warned() {
        let config = Config::from_toml(
            "[[profiles]]\nname = \"a\"\nagent = \"claude\"\n\
             [[profiles]]\nname = \"a\"\nagent = \"codex\"\n\
             [relay]\norder = [\"a\", \"ghost\"]\n",
        )
        .unwrap();
        let warnings = config.warnings();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("“a”"));
        assert!(warnings[1].contains("“ghost”"));
        assert!(Config::default().warnings().is_empty());
    }

    #[test]
    fn tilde_paths_resolve_against_the_user_home() {
        let config = Config::from_toml(
            "[harness]\npreamble = \"~/p.md\"\n\
             [[profiles]]\nname = \"c2\"\nagent = \"claude\"\nhome = \"~/.claude-2\"\n\
             [[profiles]]\nname = \"x\"\nagent = \"codex\"\nhome = \"/abs/x\"\n",
        )
        .unwrap()
        .resolved(Path::new("/home/u"));
        assert_eq!(config.harness.preamble, Some(PathBuf::from("/home/u/p.md")));
        assert_eq!(
            config.profiles[0].home,
            Some(PathBuf::from("/home/u/.claude-2"))
        );
        assert_eq!(config.profiles[1].home, Some(PathBuf::from("/abs/x")));
    }

    #[test]
    fn claude_mode_is_read_and_absent_by_default() {
        let config = Config::from_toml("[agent]\nclaude_mode = \"default\"\n").unwrap();
        assert_eq!(config.agent.claude_mode.as_deref(), Some("default"));
        assert_eq!(Config::default().agent.claude_mode, None);
    }

    #[test]
    fn by_default_the_default_agent_goes_first() {
        let config = Config::from_toml("[agent]\ndefault = \"codex\"\n").unwrap();
        let agents: Vec<Agent> = config
            .ordered_profiles()
            .into_iter()
            .map(|p| p.agent)
            .collect();
        assert_eq!(agents[0], Agent::Codex);
        assert_eq!(agents.len(), 3);
    }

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
    fn without_profiles_there_is_one_per_agent_and_the_default_goes_first() {
        let config = Config::from_toml("[agent]\ndefault = \"grok\"").unwrap();
        let names: Vec<String> = config.profiles().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["claude", "codex", "grok"]);
        assert_eq!(config.relay_order(), ["grok", "claude", "codex"]);
        assert_eq!(config.profiles()[0], Profile::of(Agent::Claude));
    }

    #[test]
    fn reads_profiles_and_relay_order() {
        let config = Config::from_toml(
            r#"
            [[profiles]]
            name = "claude-2"
            agent = "claude"
            home = "~/.claude-cuenta2"
            [[profiles]]
            name = "codex"
            agent = "codex"
            [relay]
            order = ["claude-2", "codex"]
            "#,
        )
        .unwrap();
        assert_eq!(
            config.profiles()[0],
            Profile {
                name: "claude-2".into(),
                agent: Agent::Claude,
                home: Some(PathBuf::from("~/.claude-cuenta2")),
            }
        );
        assert_eq!(config.relay_order(), ["claude-2", "codex"]);
    }

    #[test]
    fn agent_names_match_the_config_spelling() {
        for agent in Agent::ALL {
            let parsed: AgentConfig =
                toml::from_str(&format!("default = \"{}\"", agent.name())).unwrap();
            assert_eq!(parsed.default, agent);
        }
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(Config::from_toml("[skills]\ndisabeld = []").is_err());
    }

    #[test]
    fn the_language_is_english_unless_the_config_says_spanish() {
        let language = |text| Config::from_toml(text).unwrap().ui.language;
        assert_eq!(language(""), lang::Language::English);
        assert_eq!(language("[ui]\nlanguage = \"es\""), lang::Language::Spanish);
        assert!(Config::from_toml("[ui]\nlanguage = \"fr\"").is_err());
    }
}
