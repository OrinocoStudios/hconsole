//! The text a session starts with: the user's base preamble, plus (for
//! agents that do not load skills themselves) a short index of the enabled
//! skills, which the agent reads on demand.

use std::fmt::Write;

use crate::skills::Skill;
use crate::text::cap;

/// Longest description kept in the index.
const MAX_DESCRIPTION: usize = 120;

pub fn build(base: &str, skills: &[&Skill]) -> String {
    let mut text = base.trim().to_owned();
    if skills.is_empty() {
        return text;
    }
    text.push_str("\n\n## Skills\nRead a skill's file before using it.");
    for skill in skills {
        let file = skill.dir.join("SKILL.md");
        let _ = write!(
            text,
            "\n- {}: {} ({})",
            skill.name,
            cap(&skill.description, MAX_DESCRIPTION),
            file.display()
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn base_alone_when_no_skills() {
        assert_eq!(build("  Be brief.\n\n", &[]), "Be brief.");
    }

    #[test]
    fn lists_each_skill_with_its_file() {
        let skills = [Skill {
            name: "tdd".into(),
            description: "Tests first.".into(),
            dir: PathBuf::from("/skills/tdd"),
        }];
        assert_eq!(
            build("Be brief.", &[&skills[0]]),
            "Be brief.\n\n## Skills\nRead a skill's file before using it.\n- tdd: Tests first. (/skills/tdd/SKILL.md)"
        );
    }
}
