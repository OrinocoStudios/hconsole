//! The text a session starts with: the user's base preamble, plus (for
//! agents that do not load skills themselves) a short index of the enabled
//! skills, which the agent reads on demand.

use std::fmt::Write;

use crate::launch::READ_SKILL_TOOL;
use crate::skills::Skill;
use crate::text::cap;

/// Longest description kept in the index.
const MAX_DESCRIPTION: usize = 120;

/// How the agent gets at a skill's text.
#[derive(Clone, Copy)]
pub enum SkillsFrom {
    /// Reads `SKILL.md` itself.
    Files,
    /// Asks the remote tools' `read_skill`: over SSH its own file tools are off.
    ReadSkillTool,
}

pub fn build(base: &str, skills: &[&Skill], from: SkillsFrom) -> String {
    let mut text = base.trim().to_owned();
    if skills.is_empty() {
        return text;
    }
    text.push_str("\n\n## Skills\n");
    match from {
        SkillsFrom::Files => text.push_str("Read a skill's file before using it."),
        SkillsFrom::ReadSkillTool => {
            let _ = write!(
                text,
                "Load a skill with the `{READ_SKILL_TOOL}` tool before using it."
            );
        }
    }
    for skill in skills {
        let _ = write!(
            text,
            "\n- {}: {}",
            skill.name,
            cap(&skill.description, MAX_DESCRIPTION)
        );
        if let SkillsFrom::Files = from {
            let _ = write!(text, " ({})", skill.file().display());
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn base_alone_when_no_skills() {
        assert_eq!(
            build("  Be brief.\n\n", &[], SkillsFrom::Files),
            "Be brief."
        );
    }

    #[test]
    fn lists_each_skill_with_its_file() {
        let skills = [Skill {
            name: "tdd".into(),
            description: "Tests first.".into(),
            dir: PathBuf::from("/skills/tdd"),
        }];
        assert_eq!(
            build("Be brief.", &[&skills[0]], SkillsFrom::Files),
            "Be brief.\n\n## Skills\nRead a skill's file before using it.\n- tdd: Tests first. (/skills/tdd/SKILL.md)"
        );
    }

    #[test]
    fn through_the_tool_skills_are_named_not_located() {
        let skills = [Skill {
            name: "tdd".into(),
            description: "Tests first.".into(),
            dir: PathBuf::from("/skills/tdd"),
        }];
        assert_eq!(
            build("Be brief.", &[&skills[0]], SkillsFrom::ReadSkillTool),
            "Be brief.\n\n## Skills\nLoad a skill with the `read_skill` tool before using it.\n- tdd: Tests first."
        );
    }
}
