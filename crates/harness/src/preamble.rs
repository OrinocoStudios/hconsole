//! The text a session starts with: the user's base preamble, plus (for
//! agents that do not load skills themselves) a short index of the enabled
//! skills, which the agent reads on demand.

use std::fmt::Write;

use crate::skills::Skill;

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
            short(&skill.description),
            file.display()
        );
    }
    text
}

/// `description` cut to [`MAX_DESCRIPTION`] chars; the skill file has the rest.
fn short(description: &str) -> String {
    if description.chars().count() <= MAX_DESCRIPTION {
        return description.to_owned();
    }
    let mut cut: String = description.chars().take(MAX_DESCRIPTION).collect();
    cut.push('…');
    cut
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

    #[test]
    fn keeps_short_descriptions_whole() {
        assert_eq!(
            short("Use for X. Also triggers on Y."),
            "Use for X. Also triggers on Y."
        );
    }

    #[test]
    fn cuts_long_descriptions_on_a_char_boundary() {
        let long = "ñ".repeat(200);
        let cut = short(&long);
        assert_eq!(cut.chars().count(), MAX_DESCRIPTION + 1);
        assert!(cut.ends_with('…'));
    }
}
