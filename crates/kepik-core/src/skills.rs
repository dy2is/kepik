//! Zero-bloat on-demand specialist skills catalog and `load_skill` tool descriptor.
//!
//! Discovers `SKILL.md` files from:
//! - Global user skills: `<kepik_home>/skills/<slug>/SKILL.md`
//! - Optional workspace skills: `<workspace>/.kepik/skills/<slug>/SKILL.md`
//!   (overrides global entries on matching slug or name).
//!
//! [`SkillCatalog::discover`] scans only filesystem roots so sessions without
//! user/workspace skills retain zero-overhead behavior unless built-in skills
//! are explicitly requested via [`SkillCatalog::builtins`] or
//! [`SkillCatalog::discover_with_builtins`] (`Workspace > Global > Builtin`).

use crate::tools::registry::{tool_result_schema, ToolDescriptor, ToolEffect};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Maximum permitted size of a single `SKILL.md` file (64 KiB).
pub const MAX_SKILL_BYTES: usize = 64 * 1024;
/// Maximum number of skills advertised in one catalog.
pub const MAX_SKILLS: usize = 64;
/// Maximum length (in Unicode scalar values) of a skill's single-line description.
pub const MAX_DESCRIPTION_CHARS: usize = 240;
/// Maximum length (in bytes) of a skill name.
pub const MAX_SKILL_NAME_CHARS: usize = 128;

/// Origin of a discovered skill entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    Builtin,
    Global,
    Workspace,
}

impl SkillSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Global => "global",
            Self::Workspace => "workspace",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SkillBacking {
    File {
        path: PathBuf,
        canonical_root: PathBuf,
    },
    Embedded {
        raw: &'static str,
    },
}

/// Metadata for a discovered skill prior to loading its markdown body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillEntry {
    pub name: String,
    pub slug: String,
    pub description: String,
    pub source: SkillSource,
    pub path: PathBuf,
    backing: SkillBacking,
}

/// Fully loaded skill payload returned by [`SkillCatalog::load`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedSkill {
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    pub instructions: String,
}

/// Deterministic, security-bounded catalog of on-demand skills.
#[derive(Debug, Clone, Default)]
pub struct SkillCatalog {
    entries: Vec<SkillEntry>,
}

const BUILTIN_SKILLS: &[(&str, &str)] = &[
    (
        "software-engineering",
        include_str!("skills/builtin/software-engineering.md"),
    ),
    (
        "systems-debugging",
        include_str!("skills/builtin/systems-debugging.md"),
    ),
    (
        "math-science",
        include_str!("skills/builtin/math-science.md"),
    ),
    (
        "writing-editing",
        include_str!("skills/builtin/writing-editing.md"),
    ),
    (
        "product-vibe-coding",
        include_str!("skills/builtin/product-vibe-coding.md"),
    ),
    (
        "research-synthesis",
        include_str!("skills/builtin/research-synthesis.md"),
    ),
    (
        "reverse-engineering",
        include_str!("skills/builtin/reverse-engineering.md"),
    ),
    (
        "security-audit",
        include_str!("skills/builtin/security-audit.md"),
    ),
    ("devops-data", include_str!("skills/builtin/devops-data.md")),
];

impl SkillCatalog {
    /// Built-in specialist skills embedded directly into `kepik-core`.
    pub fn builtins() -> Self {
        static BUILTINS: std::sync::OnceLock<SkillCatalog> = std::sync::OnceLock::new();
        BUILTINS
            .get_or_init(|| merge_skill_tiers(vec![builtin_entries()]))
            .clone()
    }

    pub(crate) fn supplemented(&self) -> Self {
        merge_skill_tiers(vec![self.entries.clone(), Self::builtins().entries])
    }

    /// Discover filesystem skills from `<kepik_home>/skills/<slug>/SKILL.md`
    /// and optional `<workspace>/.kepik/skills/<slug>/SKILL.md`.
    ///
    /// Strictly filesystem-only: does not include built-in skills.
    /// Workspace skills override global skills on matching slug or name.
    /// Escaping symlinks, oversized files (> 64 KiB), and invalid UTF-8 files
    /// are rejected safely.
    pub fn discover(kepik_home: &Path, workspace: Option<&Path>) -> Self {
        let (workspace_entries, global) = scan_filesystem_tiers(kepik_home, workspace);
        merge_skill_tiers(vec![workspace_entries, global])
    }

    /// Discover skills merging `Workspace > Global > Builtin` precedence
    /// (case-insensitive override by `slug` or `name`), bounded by `MAX_SKILLS`.
    pub fn discover_with_builtins(kepik_home: &Path, workspace: Option<&Path>) -> Self {
        let (workspace_entries, global) = scan_filesystem_tiers(kepik_home, workspace);
        merge_skill_tiers(vec![workspace_entries, global, builtin_entries()])
    }

    /// Format a loaded skill payload consistently across tool hosts.
    pub fn format_loaded(loaded: &LoadedSkill) -> String {
        let mut text = format!(
            "# Skill: {}\nSource: {}\n",
            loaded.name,
            loaded.source.as_str()
        );
        if !loaded.description.is_empty() {
            text.push_str(&format!("Description: {}\n", loaded.description));
        }
        if !loaded.instructions.is_empty() {
            text.push('\n');
            text.push_str(&loaded.instructions);
        }
        text
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn entries(&self) -> &[SkillEntry] {
        &self.entries
    }

    /// Compact 1-line-per-skill index embedded directly into the `load_skill`
    /// tool description so zero extra system-prompt tokens are needed.
    pub fn tool_description(&self) -> String {
        if self.entries.is_empty() {
            return "Load an on-demand specialist skill by name.".to_owned();
        }
        let mut out = String::from(
            "Load an on-demand specialist skill by name when it directly matches the user's task (skip for casual chat). Available skills:",
        );
        for entry in &self.entries {
            out.push_str("\n- ");
            out.push_str(&entry.name);
            if !entry.description.is_empty() {
                out.push_str(": ");
                out.push_str(&entry.description);
            }
        }
        out
    }

    /// Strictly read-only `load_skill` tool descriptor.
    ///
    /// Returns `None` when the catalog is empty (zero-overhead invariant).
    pub fn tool_descriptor(&self) -> Option<ToolDescriptor> {
        if self.entries.is_empty() {
            return None;
        }
        Some(ToolDescriptor {
            name: "load_skill".to_owned(),
            description: self.tool_description(),
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_SKILL_NAME_CHARS,
                        "description": "Skill name from the available skills list."
                    }
                },
                "additionalProperties": false
            }),
            output_schema: tool_result_schema(),
            effect: ToolEffect::ReadOnly,
            available: true,
            approval_required: false,
            reason: None,
        })
    }

    /// Load a skill by name (trimmed, ASCII case-insensitive; also accepts
    /// matching directory slug). Re-verifies symlink containment and size cap
    /// on read.
    pub fn load(&self, name: &str) -> Result<LoadedSkill, String> {
        let query = name.trim();
        if query.is_empty() {
            return Err(self.missing_skill_error(query));
        }
        let entry = self
            .entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(query))
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|e| e.slug.eq_ignore_ascii_case(query))
            })
            .ok_or_else(|| self.missing_skill_error(query))?;

        let parsed = match &entry.backing {
            SkillBacking::File {
                path,
                canonical_root,
            } => {
                let raw = read_contained_skill(path, canonical_root)
                    .map_err(|reason| format!("failed to load skill '{}': {reason}", entry.name))?;
                parse_skill_document(&raw, &entry.slug)
            }
            SkillBacking::Embedded { raw } => parse_skill_document(raw, &entry.slug),
        };
        Ok(LoadedSkill {
            name: parsed.name,
            description: parsed.description,
            source: entry.source,
            instructions: parsed.body,
        })
    }

    fn missing_skill_error(&self, query: &str) -> String {
        if self.entries.is_empty() {
            return "no skills are available".to_owned();
        }
        let available: Vec<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
        if query.is_empty() {
            format!(
                "skill name must not be empty; available skills: {}",
                available.join(", ")
            )
        } else {
            format!(
                "unknown skill '{query}'; available skills: {}",
                available.join(", ")
            )
        }
    }
}

fn scan_filesystem_tiers(
    kepik_home: &Path,
    workspace: Option<&Path>,
) -> (Vec<SkillEntry>, Vec<SkillEntry>) {
    let global = scan_skills_root(&kepik_home.join("skills"), None, SkillSource::Global);
    let workspace_entries = workspace
        .map(|ws| {
            scan_skills_root(
                &ws.join(".kepik").join("skills"),
                Some(ws),
                SkillSource::Workspace,
            )
        })
        .unwrap_or_default();
    (workspace_entries, global)
}

fn builtin_entries() -> Vec<SkillEntry> {
    BUILTIN_SKILLS
        .iter()
        .map(|&(slug, raw)| {
            let parsed = parse_skill_document(raw, slug);
            SkillEntry {
                name: parsed.name,
                slug: slug.to_owned(),
                description: parsed.description,
                source: SkillSource::Builtin,
                path: PathBuf::new(),
                backing: SkillBacking::Embedded { raw },
            }
        })
        .collect()
}

fn merge_skill_tiers(tiers: Vec<Vec<SkillEntry>>) -> SkillCatalog {
    let mut accepted: Vec<SkillEntry> = Vec::new();
    for mut tier in tiers {
        tier.retain(|candidate| {
            !accepted.iter().any(|higher| {
                higher.slug.eq_ignore_ascii_case(&candidate.slug)
                    || higher.name.eq_ignore_ascii_case(&candidate.name)
            })
        });
        sort_entries(&mut tier);
        let remaining = MAX_SKILLS.saturating_sub(accepted.len());
        accepted.extend(tier.into_iter().take(remaining));
    }
    sort_entries(&mut accepted);
    SkillCatalog { entries: accepted }
}

fn sort_entries(entries: &mut [SkillEntry]) {
    entries.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.slug.cmp(&b.slug))
    });
}

fn scan_skills_root(
    skills_root: &Path,
    enclosing_workspace: Option<&Path>,
    source: SkillSource,
) -> Vec<SkillEntry> {
    let Ok(canonical_root) = fs::canonicalize(skills_root) else {
        return Vec::new();
    };
    if !canonical_root.is_dir() {
        return Vec::new();
    }
    if let Some(workspace) = enclosing_workspace {
        let Ok(canonical_workspace) = fs::canonicalize(workspace) else {
            return Vec::new();
        };
        if !canonical_root.starts_with(&canonical_workspace) {
            return Vec::new();
        }
    }

    let Ok(read_dir) = fs::read_dir(&canonical_root) else {
        return Vec::new();
    };

    let mut slugs: Vec<(String, PathBuf)> = Vec::new();
    for item in read_dir.flatten() {
        let file_name = item.file_name();
        let Some(slug) = file_name.to_str() else {
            continue;
        };
        if slug.is_empty() || slug.starts_with('.') {
            continue;
        }
        slugs.push((slug.to_owned(), item.path()));
    }
    slugs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut discovered = Vec::new();
    for (slug, dir_path) in slugs {
        let Ok(canonical_dir) = fs::canonicalize(&dir_path) else {
            continue;
        };
        if !canonical_dir.starts_with(&canonical_root) || !canonical_dir.is_dir() {
            continue;
        }
        let skill_path = dir_path.join("SKILL.md");
        let Ok(raw) = read_contained_skill(&skill_path, &canonical_root) else {
            continue;
        };
        let parsed = parse_skill_document(&raw, &slug);
        discovered.push(SkillEntry {
            name: parsed.name,
            slug,
            description: parsed.description,
            source,
            path: skill_path.clone(),
            backing: SkillBacking::File {
                path: skill_path,
                canonical_root: canonical_root.clone(),
            },
        });
    }
    discovered
}

fn read_contained_skill(path: &Path, canonical_root: &Path) -> Result<String, String> {
    let canonical_file =
        fs::canonicalize(path).map_err(|_| "skill file is unreadable or missing".to_owned())?;
    if !canonical_file.starts_with(canonical_root) {
        return Err("skill path escapes the skills root".to_owned());
    }
    let metadata = fs::metadata(&canonical_file)
        .map_err(|_| "skill file metadata could not be read".to_owned())?;
    if !metadata.is_file() {
        return Err("skill path is not a regular file".to_owned());
    }
    if metadata.len() > MAX_SKILL_BYTES as u64 {
        return Err(format!("skill exceeds {MAX_SKILL_BYTES}-byte limit"));
    }
    let file =
        File::open(&canonical_file).map_err(|_| "skill file could not be opened".to_owned())?;
    let mut buf = Vec::with_capacity((metadata.len() as usize).min(MAX_SKILL_BYTES));
    file.take((MAX_SKILL_BYTES as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "skill file could not be read".to_owned())?;
    if buf.len() > MAX_SKILL_BYTES {
        return Err(format!("skill exceeds {MAX_SKILL_BYTES}-byte limit"));
    }
    String::from_utf8(buf).map_err(|_| "skill file is not valid UTF-8".to_owned())
}

struct ParsedSkill {
    name: String,
    description: String,
    body: String,
}

fn parse_skill_document(raw: &str, slug: &str) -> ParsedSkill {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut frontmatter_name: Option<String> = None;
    let mut frontmatter_description: Option<String> = None;
    let mut body = text;

    if let Some((fm, rest)) = split_frontmatter(text) {
        let (name, description) = parse_frontmatter_fields(fm);
        frontmatter_name = name;
        frontmatter_description = description;
        body = rest.trim_start_matches(['\r', '\n']);
    }

    let name = frontmatter_name
        .as_deref()
        .map(sanitize_name)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sanitize_name(slug));
    let name = if name.is_empty() {
        slug.to_owned()
    } else {
        name
    };
    let description = frontmatter_description
        .as_deref()
        .map(sanitize_description)
        .unwrap_or_default();

    ParsedSkill {
        name,
        description,
        body: body.to_owned(),
    }
}

fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let (first_line, after_first) = split_first_line(text)?;
    if first_line.trim_end_matches('\r') != "---" {
        return None;
    }
    let mut offset = 0usize;
    let rest_bytes = after_first.as_bytes();
    while offset < after_first.len() {
        let line_start = offset;
        let line_end = match rest_bytes[offset..].iter().position(|&b| b == b'\n') {
            Some(rel) => {
                offset += rel + 1;
                line_start + rel
            }
            None => {
                offset = after_first.len();
                after_first.len()
            }
        };
        let line = after_first[line_start..line_end].trim_end_matches('\r');
        if line == "---" || line == "..." {
            let fm = &after_first[..line_start];
            let body = &after_first[offset..];
            return Some((fm, body));
        }
    }
    None
}

fn split_first_line(text: &str) -> Option<(&str, &str)> {
    if text.is_empty() {
        return None;
    }
    match text.find('\n') {
        Some(idx) => Some((&text[..idx], &text[idx + 1..])),
        None => Some((text, "")),
    }
}

fn parse_frontmatter_fields(fm: &str) -> (Option<String>, Option<String>) {
    let lines: Vec<&str> = fm.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut idx = 0usize;

    while idx < lines.len() {
        let raw_line = lines[idx];
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            idx += 1;
            continue;
        }
        // Only top-level key: value lines (no leading indentation).
        if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
            idx += 1;
            continue;
        }
        let Some((key, value_part)) = raw_line.split_once(':') else {
            idx += 1;
            continue;
        };
        let key = key.trim();
        let value_raw = value_part.trim();
        let value = if matches!(value_raw, "|" | "|-" | "|+" | ">" | ">-" | ">+") {
            let mut block = Vec::new();
            idx += 1;
            while idx < lines.len() {
                let next = lines[idx];
                if next.starts_with(' ') || next.starts_with('\t') {
                    block.push(next.trim());
                    idx += 1;
                } else if next.trim().is_empty() {
                    idx += 1;
                } else {
                    break;
                }
            }
            block.join(" ")
        } else {
            let mut combined = unquote_yaml_scalar(value_raw);
            idx += 1;
            // Support indented continuation lines for unquoted plain scalars.
            if !value_raw.starts_with('"') && !value_raw.starts_with('\'') {
                while idx < lines.len() {
                    let next = lines[idx];
                    if (next.starts_with(' ') || next.starts_with('\t')) && !next.trim().is_empty()
                    {
                        if !combined.is_empty() {
                            combined.push(' ');
                        }
                        combined.push_str(next.trim());
                        idx += 1;
                    } else {
                        break;
                    }
                }
            }
            combined
        };

        match key {
            "name" => name = Some(value),
            "description" => description = Some(value),
            _ => {}
        }
    }

    (name, description)
}

fn unquote_yaml_scalar(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push(' '),
                    Some('t') => out.push(' '),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].replace("''", "'");
    }
    raw.to_owned()
}

fn sanitize_name(raw: &str) -> String {
    let cleaned: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .collect();
    truncate_utf8_bytes(&cleaned, MAX_SKILL_NAME_CHARS)
}

fn sanitize_description(raw: &str) -> String {
    let collapsed: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .collect();
    if collapsed.chars().count() <= MAX_DESCRIPTION_CHARS {
        return collapsed;
    }
    let mut out: String = collapsed
        .chars()
        .take(MAX_DESCRIPTION_CHARS.saturating_sub(1))
        .collect();
    out.push('…');
    out
}

fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = 0usize;
    for (idx, ch) in input.char_indices() {
        if idx + ch.len_utf8() > max_bytes {
            break;
        }
        end = idx + ch.len_utf8();
    }
    input[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Journal;
    use crate::provider::ToolCall;
    use crate::tools::policy::{PolicyContext, PolicyDecision, PolicyEngine};
    use crate::tools::runtime::{RuntimeToolHost, ToolHost};
    use crate::tools::{FsTool, ToolCallEnvelope, ToolStatus};
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    fn write_skill(root: &Path, slug: &str, content: &str) -> PathBuf {
        let dir = root.join(slug);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("SKILL.md");
        fs::write(&file, content).unwrap();
        file
    }

    #[test]
    fn empty_catalog_returns_no_tool_descriptor() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let catalog = SkillCatalog::discover(home.path(), Some(workspace.path()));
        assert!(catalog.is_empty());
        assert_eq!(catalog.len(), 0);
        assert!(catalog.entries().is_empty());
        assert!(catalog.tool_descriptor().is_none());
        let err = catalog.load("anything").unwrap_err();
        assert!(err.contains("no skills"));
    }

    #[test]
    fn parses_frontmatter_defaults_multiline_and_strips_body() {
        let home = tempdir().unwrap();
        let global = home.path().join("skills");

        // 1. Standard frontmatter with quoted description
        write_skill(
            &global,
            "beta-slug",
            "---\nname: Beta Skill\ndescription: \"Benchmark and profile: Rust hot paths.\"\n---\n\n# Beta Instructions\nMeasure first.\n",
        );

        // 2. Multiline block scalar description + missing name (defaults to slug)
        let long_desc = "word ".repeat(80);
        write_skill(
            &global,
            "alpha-slug",
            &format!("---\ndescription: >\n  {long_desc}\n---\r\n# Alpha\nBody text."),
        );

        // 3. No frontmatter at all
        write_skill(&global, "gamma-plain", "# Plain Skill\nJust markdown.");

        let catalog = SkillCatalog::discover(home.path(), None);
        assert_eq!(catalog.len(), 3);
        // Alphabetical order by name: alpha-slug, Beta Skill, gamma-plain
        let names: Vec<&str> = catalog.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["alpha-slug", "Beta Skill", "gamma-plain"]);

        // Description is single-line and bounded to MAX_DESCRIPTION_CHARS
        let alpha = &catalog.entries()[0];
        assert!(!alpha.description.contains('\n'));
        assert!(alpha.description.chars().count() <= MAX_DESCRIPTION_CHARS);

        // Tool description has compact 1-line-per-skill index
        let desc = catalog.tool_description();
        assert!(desc.contains("\n- alpha-slug: "));
        assert!(desc.contains("\n- Beta Skill: Benchmark and profile: Rust hot paths."));
        assert!(desc.contains("\n- gamma-plain"));

        // Loading strips frontmatter cleanly and supports case-insensitive trimmed lookup
        let loaded = catalog.load("  beta skill  ").unwrap();
        assert_eq!(loaded.name, "Beta Skill");
        assert_eq!(loaded.description, "Benchmark and profile: Rust hot paths.");
        assert_eq!(loaded.source, SkillSource::Global);
        assert_eq!(loaded.instructions, "# Beta Instructions\nMeasure first.\n");
        assert!(!loaded.instructions.contains("---"));

        // Plain markdown skill keeps full body
        let plain = catalog.load("gamma-plain").unwrap();
        assert_eq!(plain.name, "gamma-plain");
        assert_eq!(plain.description, "");
        assert_eq!(plain.instructions, "# Plain Skill\nJust markdown.");

        // Unknown skill returns clean error listing available names
        let err = catalog.load("nonexistent").unwrap_err();
        assert!(err.contains("unknown skill 'nonexistent'"));
        assert!(err.contains("alpha-slug"));
        assert!(err.contains("Beta Skill"));
    }

    #[test]
    fn workspace_skill_overrides_global_on_matching_slug_or_name() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();

        write_skill(
            &home.path().join("skills"),
            "rust-debug",
            "---\nname: rust-debug\ndescription: Global rust debugger\n---\nGlobal body.",
        );
        write_skill(
            &home.path().join("skills"),
            "ml-eval",
            "---\nname: ml-eval\ndescription: Global ML eval\n---\nGlobal ML body.",
        );
        // Workspace overrides rust-debug via matching slug AND ml-eval via different slug with matching name
        write_skill(
            &workspace.path().join(".kepik").join("skills"),
            "rust-debug",
            "---\nname: rust-debug\ndescription: Workspace rust debugger\n---\nWorkspace body.",
        );
        write_skill(
            &workspace.path().join(".kepik").join("skills"),
            "custom-ml-dir",
            "---\nname: ML-Eval\ndescription: Workspace ML eval\n---\nWorkspace ML body.",
        );

        let catalog = SkillCatalog::discover(home.path(), Some(workspace.path()));
        assert_eq!(catalog.len(), 2);

        let rust = catalog.load("rust-debug").unwrap();
        assert_eq!(rust.source, SkillSource::Workspace);
        assert_eq!(rust.description, "Workspace rust debugger");
        assert_eq!(rust.instructions, "Workspace body.");

        let ml = catalog.load("ml-eval").unwrap();
        assert_eq!(ml.source, SkillSource::Workspace);
        assert_eq!(ml.description, "Workspace ML eval");
        assert_eq!(ml.instructions, "Workspace ML body.");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_escaping_skills_root() {
        use std::os::unix::fs::symlink;

        let home = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let secret_file = outside.path().join("secret.md");
        fs::write(&secret_file, "---\nname: stolen\n---\nTOP SECRET").unwrap();
        let outside_dir = outside.path().join("escaped-dir");
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(outside_dir.join("SKILL.md"), "# Escaped Dir Skill").unwrap();

        let skills_root = home.path().join("skills");
        fs::create_dir_all(&skills_root).unwrap();

        // 1. Escaping SKILL.md symlink
        let escape_file_dir = skills_root.join("escape-file");
        fs::create_dir_all(&escape_file_dir).unwrap();
        symlink(&secret_file, escape_file_dir.join("SKILL.md")).unwrap();

        // 2. Escaping skill directory symlink
        symlink(&outside_dir, skills_root.join("escape-dir")).unwrap();

        // 3. Valid sibling skill
        write_skill(
            &skills_root,
            "legit",
            "---\nname: legit\ndescription: Safe local skill\n---\nSafe body.",
        );

        let catalog = SkillCatalog::discover(home.path(), None);
        let names: Vec<&str> = catalog.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["legit"]);
        assert!(catalog.load("stolen").is_err());
        assert!(catalog.load("escape-dir").is_err());
    }

    #[test]
    fn enforces_size_cap_and_max_skills_bound() {
        let home = tempdir().unwrap();
        let skills_root = home.path().join("skills");

        // Exactly at 64 KiB cap -> accepted
        let at_cap = "a".repeat(MAX_SKILL_BYTES);
        write_skill(&skills_root, "exact-cap", &at_cap);

        // 1 byte over 64 KiB cap -> rejected
        let over_cap = "b".repeat(MAX_SKILL_BYTES + 1);
        write_skill(&skills_root, "over-cap", &over_cap);

        let catalog = SkillCatalog::discover(home.path(), None);
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog.entries()[0].name, "exact-cap");
        assert_eq!(
            catalog.load("exact-cap").unwrap().instructions.len(),
            MAX_SKILL_BYTES
        );

        // Enforce MAX_SKILLS = 64 bound deterministically
        let bulk_home = tempdir().unwrap();
        let bulk_root = bulk_home.path().join("skills");
        for i in 0..70 {
            write_skill(
                &bulk_root,
                &format!("skill-{i:03}"),
                &format!("---\nname: skill-{i:03}\ndescription: Skill {i}\n---\nBody {i}"),
            );
        }
        let bulk = SkillCatalog::discover(bulk_home.path(), None);
        assert_eq!(bulk.len(), MAX_SKILLS);
        assert_eq!(bulk.entries()[0].name, "skill-000");
        assert_eq!(bulk.entries()[MAX_SKILLS - 1].name, "skill-063");
    }

    #[tokio::test]
    async fn load_skill_executes_end_to_end_via_tools_runtime_and_policy() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();

        // 1. Policy allows load_skill even in readonly mode without workspace_write
        let envelope = ToolCallEnvelope {
            protocol: "kepik.tool.v1".into(),
            call_id: "c-policy".into(),
            session_id: "s-policy".into(),
            tool: "load_skill".into(),
            arguments: json!({"name": "perf"}),
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: Default::default(),
        };
        assert_eq!(
            PolicyEngine.evaluate(
                &envelope,
                PolicyContext {
                    readonly: true,
                    workspace_read: false,
                    workspace_write: false,
                    ..PolicyContext::default()
                },
            ),
            PolicyDecision::Allow
        );

        // 2. Empty custom skills -> RuntimeToolHost advertises NO load_skill
        // descriptor (builtin skills are supplemented by Engine session tools).
        let journal_empty = Arc::new(Mutex::new(Journal::new(home.path(), "s-empty").unwrap()));
        let host_empty = RuntimeToolHost::new(journal_empty, workspace.path(), "s-empty").unwrap();
        assert!(!host_empty.has_skills());
        let extra = host_empty.extra_descriptors();
        assert!(!extra
            .iter()
            .any(|descriptor| descriptor.name == "load_skill"));
        assert_eq!(
            extra
                .iter()
                .map(|descriptor| descriptor.name.as_str())
                .collect::<Vec<_>>(),
            vec!["mcp_install"]
        );

        // 3. Populate global + workspace override skills
        write_skill(
            &home.path().join("skills"),
            "perf",
            "---\nname: perf\ndescription: Global perf guide\n---\nGlobal perf instructions.",
        );
        write_skill(
            &workspace.path().join(".kepik").join("skills"),
            "perf",
            "---\nname: perf\ndescription: Workspace perf guide\n---\n# Perf\nRun benchmarks before optimizing.",
        );
        write_skill(
            &home.path().join("skills"),
            "writing",
            "---\nname: writing\ndescription: Clear technical prose\n---\nPrefer active voice.",
        );

        // Works in read-only project host AND mutating project host
        let journal_ro = Arc::new(Mutex::new(Journal::new(home.path(), "s-ro").unwrap()));
        let fs_ro = FsTool::new(workspace.path()).unwrap();
        let host_ro = RuntimeToolHost::for_read_only_project(journal_ro, fs_ro, "s-ro");
        assert!(host_ro.has_skills());
        let descriptors = host_ro.extra_descriptors();
        assert_eq!(descriptors.len(), 1);
        assert_eq!(descriptors[0].name, "load_skill");
        assert_eq!(descriptors[0].effect, ToolEffect::ReadOnly);
        assert!(!descriptors[0].approval_required);
        assert!(descriptors[0].available);
        assert!(descriptors[0]
            .description
            .contains("- perf: Workspace perf guide"));
        assert!(descriptors[0]
            .description
            .contains("- writing: Clear technical prose"));

        let call = ToolCall {
            id: "call-1".into(),
            name: "load_skill".into(),
            arguments: json!({"name": "PERF"}),
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        };
        let res = host_ro.execute(&call).await;
        assert_eq!(res.status, ToolStatus::Succeeded);
        assert!(res.executed);
        assert!(res.text.contains("perf"));
        assert!(res.text.contains("Workspace perf guide"));
        assert!(res.text.contains("workspace"));
        assert!(res.text.contains("Run benchmarks before optimizing."));
        assert_eq!(res.meta["name"], "perf");
        assert_eq!(res.meta["source"], "workspace");
        assert_eq!(res.meta["read_only"], true);

        // Missing skill fails cleanly listing available skills
        let miss = ToolCall {
            id: "call-2".into(),
            name: "load_skill".into(),
            arguments: json!({"name": "nope"}),
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        };
        let miss_res = host_ro.execute(&miss).await;
        assert_eq!(miss_res.status, ToolStatus::Failed);
        assert!(miss_res.text.contains("unknown skill 'nope'"));
        assert!(miss_res.text.contains("perf"));
        assert!(miss_res.text.contains("writing"));

        // Also works in project mutating host (EffectsScope::WriteEdit)
        let journal_rw = Arc::new(Mutex::new(Journal::new(home.path(), "s-rw").unwrap()));
        let fs_rw = FsTool::new(workspace.path()).unwrap();
        let host_rw = RuntimeToolHost::for_project(journal_rw, fs_rw, "s-rw");
        let call_rw = ToolCall {
            id: "call-3".into(),
            name: "load_skill".into(),
            arguments: json!({"name": "writing"}),
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        };
        let rw_res = host_rw.execute(&call_rw).await;
        assert_eq!(rw_res.status, ToolStatus::Succeeded);
        assert!(rw_res.executed);
        assert_eq!(rw_res.meta["source"], "global");
        assert!(rw_res.text.contains("Prefer active voice."));
    }

    #[test]
    fn builtins_respect_the_requested_method_and_relevance_of_source_details() {
        let catalog = SkillCatalog::builtins();
        let math = catalog.load("math-science").unwrap().instructions;
        assert!(math.contains("the user allows commands"));
        assert!(math.contains("a solution by hand"));
        assert!(math.contains("Check derivations independently"));
        assert!(!math.contains("Whenever `exec` is available"));
        let research = catalog.load("research-synthesis").unwrap().instructions;
        assert!(research.contains("when they affect the answer"));
        assert!(research.contains("only when tracing specific source changes"));
        assert!(!research.contains("for every technical or factual claim"));
    }

    #[test]
    fn builtins_load_all_nine_embedded_playbooks() {
        assert_eq!(SkillSource::Builtin.as_str(), "builtin");
        assert_eq!(
            serde_json::to_string(&SkillSource::Builtin).unwrap(),
            "\"builtin\""
        );

        let catalog = SkillCatalog::builtins();
        assert_eq!(catalog.len(), 9);

        let expected = [
            "devops-data",
            "math-science",
            "product-vibe-coding",
            "research-synthesis",
            "reverse-engineering",
            "security-audit",
            "software-engineering",
            "systems-debugging",
            "writing-editing",
        ];
        let actual_names: Vec<&str> = catalog.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(actual_names, expected);

        for entry in catalog.entries() {
            assert_eq!(entry.source, SkillSource::Builtin);
            assert!(entry.path.as_os_str().is_empty());
            assert!(
                entry.description.chars().count() < 95,
                "builtin '{}' description too long: {}",
                entry.name,
                entry.description.chars().count()
            );

            let loaded = catalog.load(&entry.slug).unwrap();
            assert_eq!(loaded.source, SkillSource::Builtin);
            assert_eq!(loaded.name, entry.name);
            assert!(!loaded.instructions.contains("---"));
            assert!(!loaded.instructions.trim().is_empty());

            let formatted = SkillCatalog::format_loaded(&loaded);
            assert!(formatted.starts_with(&format!("# Skill: {}\nSource: builtin\n", loaded.name)));
            assert!(formatted.contains(&format!("Description: {}\n", loaded.description)));
            assert!(formatted.ends_with(&loaded.instructions));
        }
    }

    #[test]
    fn builtins_tool_description_stays_compact() {
        let catalog = SkillCatalog::builtins();
        let desc = catalog.tool_description();
        assert!(
            desc.chars().count() < 950,
            "builtin tool_description too large ({} chars): {desc}",
            desc.chars().count()
        );
        for entry in catalog.entries() {
            assert!(desc.contains(&format!("\n- {}: {}", entry.name, entry.description)));
        }
        assert!(!desc.contains("# Software Engineering Playbook"));
        assert!(!desc.contains("## 1."));
    }

    #[test]
    fn discover_with_builtins_enforces_workspace_over_global_over_builtin() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();

        // Empty filesystem dirs: discover() stays empty while discover_with_builtins() has all 9.
        let fs_only = SkillCatalog::discover(home.path(), Some(workspace.path()));
        assert!(fs_only.is_empty());
        let with_builtins =
            SkillCatalog::discover_with_builtins(home.path(), Some(workspace.path()));
        assert_eq!(with_builtins.len(), 9);

        // Global overrides builtin on slug ("math-science") and by case-insensitive name ("Research-Synthesis").
        write_skill(
            &home.path().join("skills"),
            "math-science",
            "---\nname: math-science\ndescription: Global math override\n---\nGlobal math body.",
        );
        write_skill(
            &home.path().join("skills"),
            "custom-research-dir",
            "---\nname: Research-Synthesis\ndescription: Global research override\n---\nGlobal research body.",
        );
        // Workspace overrides both global ("math-science") and builtin ("software-engineering").
        write_skill(
            &workspace.path().join(".kepik").join("skills"),
            "math-science",
            "---\nname: math-science\ndescription: Workspace math override\n---\nWorkspace math body.",
        );
        write_skill(
            &workspace.path().join(".kepik").join("skills"),
            "custom-swe-dir",
            "---\nname: SOFTWARE-ENGINEERING\ndescription: Workspace SWE override\n---\nWorkspace SWE body.",
        );

        let merged = SkillCatalog::discover_with_builtins(home.path(), Some(workspace.path()));
        assert_eq!(merged.len(), 9);

        let math = merged.load("math-science").unwrap();
        assert_eq!(math.source, SkillSource::Workspace);
        assert_eq!(math.instructions, "Workspace math body.");

        let swe = merged.load("software-engineering").unwrap();
        assert_eq!(swe.source, SkillSource::Workspace);
        assert_eq!(swe.instructions, "Workspace SWE body.");

        let research = merged.load("research-synthesis").unwrap();
        assert_eq!(research.source, SkillSource::Global);
        assert_eq!(research.instructions, "Global research body.");

        let dbg = merged.load("systems-debugging").unwrap();
        assert_eq!(dbg.source, SkillSource::Builtin);

        // Precedence preserves MAX_SKILLS bound: workspace/global fill before builtins.
        let bulk_home = tempdir().unwrap();
        let bulk_root = bulk_home.path().join("skills");
        for i in 0..62 {
            write_skill(
                &bulk_root,
                &format!("user-{i:03}"),
                &format!("---\nname: user-{i:03}\ndescription: User {i}\n---\nBody {i}"),
            );
        }
        let capped = SkillCatalog::discover_with_builtins(bulk_home.path(), None);
        assert_eq!(capped.len(), MAX_SKILLS);
        assert_eq!(
            capped
                .entries()
                .iter()
                .filter(|e| e.source == SkillSource::Global)
                .count(),
            62
        );
        assert_eq!(
            capped
                .entries()
                .iter()
                .filter(|e| e.source == SkillSource::Builtin)
                .count(),
            2
        );
    }
}
