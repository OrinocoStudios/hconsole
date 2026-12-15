//! Skill discovery: every `<root>/<dir>/SKILL.md` is a skill.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
}

impl Skill {
    /// The skill's `SKILL.md`.
    pub fn file(&self) -> PathBuf {
        self.dir.join(SKILL_FILE)
    }
}

const SKILL_FILE: &str = "SKILL.md";

/// Where the user's own skills live, in the order `discover` prefers them.
pub fn user_roots(user_home: &Path) -> [PathBuf; 3] {
    [".claude/skills", ".agents/skills", ".codex/skills"].map(|r| user_home.join(r))
}

/// Skills found under `roots`, sorted by name. When two roots hold a skill
/// with the same name, the earlier root wins.
pub fn discover(roots: &[PathBuf]) -> Vec<Skill> {
    let mut found: BTreeMap<String, Skill> = BTreeMap::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        dirs.sort();
        for skill in dirs.iter().filter_map(|dir| read_skill(dir)) {
            found.entry(skill.name.clone()).or_insert(skill);
        }
    }
    found.into_values().collect()
}

/// `skills` without the ones named in `disabled`.
pub fn enabled<'a>(skills: &'a [Skill], disabled: &[String]) -> Vec<&'a Skill> {
    skills
        .iter()
        .filter(|s| !disabled.contains(&s.name))
        .collect()
}

fn read_skill(dir: &Path) -> Option<Skill> {
    let block = read_frontmatter(&dir.join(SKILL_FILE))?;
    let field = |key: &str| frontmatter_field(&block, key).filter(|value| !value.is_empty());
    let name = field("name").or_else(|| Some(dir.file_name()?.to_string_lossy().into_owned()))?;
    Some(Skill {
        name,
        description: field("description").unwrap_or_default(),
        dir: dir.to_path_buf(),
    })
}

/// The lines between the opening and closing `---`, read without loading
/// the skill body. An unreadable file or a missing opening `---` gives `None`.
fn read_frontmatter(file: &Path) -> Option<String> {
    let mut lines = BufReader::new(File::open(file).ok()?).lines();
    let first = lines.next()?.ok()?;
    if first.trim_start_matches('\u{feff}').trim_end() != "---" {
        return None;
    }
    let block: Vec<String> = lines
        .map_while(Result::ok)
        .take_while(|line| line.trim_end() != "---")
        .collect();
    Some(block.join("\n"))
}

/// A `key: value` from a frontmatter block. A YAML block scalar
/// (`>`, `>-`, `|`, `|-`) is joined from its indented lines into one line.
fn frontmatter_field(block: &str, key: &str) -> Option<String> {
    let mut lines = block.lines();
    let value = lines.find_map(|line| line.strip_prefix(key)?.strip_prefix(':').map(str::trim))?;
    if !matches!(value, ">" | ">-" | "|" | "|-") {
        return Some(value.trim_matches(|c| c == '"' || c == '\'').to_owned());
    }
    let folded: Vec<&str> = lines
        .take_while(|line| line.starts_with(' ') || line.is_empty())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    Some(folded.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, dir: &str, frontmatter: &str) {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(
            root.join(dir).join("SKILL.md"),
            format!("---\n{frontmatter}\n---\nBody\n"),
        )
        .unwrap();
    }

    fn names(skills: &[Skill]) -> Vec<&str> {
        skills.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn reads_name_and_description_from_frontmatter() {
        let root = tempfile::tempdir().unwrap();
        write_skill(
            root.path(),
            "folder",
            "name: caveman\ndescription: Talk short.",
        );
        let skills = discover(&[root.path().to_path_buf()]);
        assert_eq!(
            skills,
            [Skill {
                name: "caveman".into(),
                description: "Talk short.".into(),
                dir: root.path().join("folder"),
            }]
        );
    }

    #[test]
    fn falls_back_to_folder_name_and_skips_folders_without_skill_md() {
        let root = tempfile::tempdir().unwrap();
        write_skill(root.path(), "tdd", "description: Tests first.");
        fs::create_dir_all(root.path().join("not-a-skill")).unwrap();
        assert_eq!(names(&discover(&[root.path().to_path_buf()])), ["tdd"]);
    }

    #[test]
    fn earlier_root_wins_and_result_is_sorted() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        write_skill(first.path(), "b", "name: beta\ndescription: first");
        write_skill(second.path(), "b", "name: beta\ndescription: second");
        write_skill(second.path(), "a", "name: alpha\ndescription: only");
        let skills = discover(&[first.path().to_path_buf(), second.path().to_path_buf()]);
        assert_eq!(names(&skills), ["alpha", "beta"]);
        assert_eq!(skills[1].description, "first");
    }

    #[test]
    fn folds_block_scalar_descriptions() {
        let root = tempfile::tempdir().unwrap();
        write_skill(
            root.path(),
            "a",
            "name: alpha\ndescription: >\n  Line one\n  line two.\nother: x",
        );
        write_skill(root.path(), "b", "name: beta\ndescription: |\n  Kept.\n");
        let skills = discover(&[root.path().to_path_buf()]);
        assert_eq!(skills[0].description, "Line one line two.");
        assert_eq!(skills[1].description, "Kept.");
    }

    #[test]
    fn empty_name_and_bom_fall_back_sensibly() {
        let root = tempfile::tempdir().unwrap();
        write_skill(root.path(), "blank", "name: \"\"\ndescription: d");
        fs::create_dir_all(root.path().join("bom")).unwrap();
        fs::write(
            root.path().join("bom/SKILL.md"),
            "\u{feff}---\nname: with-bom\n---\n",
        )
        .unwrap();
        assert_eq!(
            names(&discover(&[root.path().to_path_buf()])),
            ["blank", "with-bom"]
        );
    }

    #[test]
    fn missing_root_is_ignored() {
        assert!(discover(&[PathBuf::from("/no/such/root")]).is_empty());
    }

    #[test]
    fn enabled_drops_disabled_and_ignores_unknown_names() {
        let skill = |name: &str| Skill {
            name: name.into(),
            description: String::new(),
            dir: PathBuf::new(),
        };
        let all = [skill("a"), skill("b"), skill("c")];
        let kept = enabled(&all, &["b".into(), "does-not-exist".into()]);
        assert_eq!(
            kept.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["a", "c"]
        );
        assert_eq!(enabled(&all, &[]).len(), 3);
    }
}
