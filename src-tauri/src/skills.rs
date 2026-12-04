//! Skills: reusable instruction packs written in the same `SKILL.md` format as Claude's
//! skills, a YAML-style front matter with `name` and `description` followed by Markdown:
//!
//! ```text
//! ---
//! name: code-reviewer
//! description: Review code for bugs and style issues.
//! ---
//! When reviewing code, ...
//! ```
//!
//! Skills are stored in the database (`skills` table) so the desktop app and the daemon share
//! them. Admins manage them in the desktop app; anyone signed in can see them and turn them
//! on in Chat, where the chosen skills are added to the system prompt.

use serde::{Deserialize, Serialize};

const MAX_NAME: usize = 64;
const MAX_DESCRIPTION: usize = 1024;
const MAX_CONTENT_BYTES: usize = 200 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillRecord {
    pub id: i64,
    pub name: String,
    pub description: String,
    /// The whole SKILL.md text, front matter included.
    pub content: String,
    /// The Markdown after the front matter: what the model is given.
    pub instructions: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSkill {
    pub name: String,
    pub description: String,
    pub instructions: String,
}

/// Parse a SKILL.md. `name` and `description` come from the front matter; values may be
/// quoted, and a `>`/`|` block scalar on the following indented lines is joined.
pub fn parse_skill(content: &str) -> Result<ParsedSkill, String> {
    if content.len() > MAX_CONTENT_BYTES {
        return Err(format!("A skill can be at most {} KB.", MAX_CONTENT_BYTES / 1024));
    }
    let text = content.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let rest = text
        .strip_prefix("---\n")
        .ok_or("A skill must start with front matter: a `---` line, `name:` and `description:`, then `---`.")?;
    let end = rest
        .find("\n---")
        .ok_or("The skill's front matter is not closed with a `---` line.")?;
    let front = &rest[..end];
    let body = rest[end + 4..].trim_start_matches(|c| c != '\n').trim().to_string();

    let mut fields: Vec<(String, String)> = Vec::new();
    for line in front.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some((_, value)) = fields.last_mut() {
                let piece = line.trim();
                if !piece.is_empty() {
                    if !value.is_empty() {
                        value.push(' ');
                    }
                    value.push_str(piece);
                }
            }
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            let value = value.trim();
            let value = if value == ">" || value == "|" || value == ">-" || value == "|-" { "" } else { value };
            fields.push((key.trim().to_string(), unquote(value)));
        }
    }
    let field = |key: &str| fields.iter().find(|(k, _)| k == key).map(|(_, v)| v.trim().to_string());
    let name = field("name").filter(|n| !n.is_empty()).ok_or("The skill's front matter needs a `name`.")?;
    let description = field("description")
        .filter(|d| !d.is_empty())
        .ok_or("The skill's front matter needs a `description`.")?;
    if name.chars().count() > MAX_NAME {
        return Err(format!("A skill name can be at most {MAX_NAME} characters."));
    }
    if description.chars().count() > MAX_DESCRIPTION {
        return Err(format!("A skill description can be at most {MAX_DESCRIPTION} characters."));
    }
    if body.is_empty() {
        return Err("The skill has no instructions after its front matter.".into());
    }
    Ok(ParsedSkill { name, description, instructions: body })
}

fn unquote(value: &str) -> String {
    let v = value.trim();
    if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
        v[1..v.len() - 1].to_string()
    } else {
        v.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_front_matter_and_body() {
        let skill = parse_skill("---\nname: reviewer\ndescription: \"Review code.\"\n---\n\nCheck for bugs.\n").unwrap();
        assert_eq!(skill.name, "reviewer");
        assert_eq!(skill.description, "Review code.");
        assert_eq!(skill.instructions, "Check for bugs.");
    }

    #[test]
    fn joins_folded_description() {
        let skill = parse_skill("---\r\nname: a\r\ndescription: >\r\n  line one\r\n  line two\r\nlicense: MIT\r\n---\r\nBody").unwrap();
        assert_eq!(skill.description, "line one line two");
        assert_eq!(skill.instructions, "Body");
    }

    #[test]
    fn rejects_incomplete_skills() {
        assert!(parse_skill("no front matter").is_err());
        assert!(parse_skill("---\nname: a\n---\nBody").is_err());
        assert!(parse_skill("---\nname: a\ndescription: b\n---\n").is_err());
        assert!(parse_skill("---\nname: a\ndescription: b\nBody").is_err());
    }
}
