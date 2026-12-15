//! Lists the skills the harness would hand to an agent.
//! Usage: cargo run -p harness --example skills -- <root>... [--disable name,...]

use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let split = args
        .iter()
        .position(|a| a == "--disable")
        .unwrap_or(args.len());
    let roots: Vec<PathBuf> = args[..split].iter().map(PathBuf::from).collect();
    let disabled: Vec<String> = args
        .get(split + 1)
        .map(|list| list.split(',').map(str::to_owned).collect())
        .unwrap_or_default();
    let all = harness::skills::discover(&roots);
    let skills = harness::skills::enabled(&all, &disabled);
    let preamble = harness::preamble::build("", &skills, harness::preamble::SkillsFrom::Files);
    println!("{} skills, preamble {} bytes", skills.len(), preamble.len());
    for skill in skills
        .iter()
        .filter(|s| s.description.is_empty() || s.description.len() < 3)
    {
        println!(
            "suspicious description: {} -> {:?}",
            skill.name, skill.description
        );
    }
}
