use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use rand::Rng;

use crate::AppResult;

pub const ENCRYPTION_KEY: &str = "OPEN_NOTEBOOK_ENCRYPTION_KEY";
pub const ENCRYPTION_KEY_PLACEHOLDER: &str = "change-me-to-a-secret-string";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvLine {
    Blank(String),
    Comment(String),
    KeyValue(KeyValueLine),
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyValueLine {
    pub original: String,
    pub key: String,
    pub value: String,
}

pub fn detect_line_ending(content: &str) -> LineEnding {
    if content.contains("\r\n") {
        LineEnding::Crlf
    } else {
        LineEnding::Lf
    }
}

pub fn parse_env_line(line: &str) -> EnvLine {
    if line.trim().is_empty() {
        return EnvLine::Blank(line.to_string());
    }

    if line.trim_start().starts_with('#') {
        return EnvLine::Comment(line.to_string());
    }

    if let Some((key, value)) = parse_key_value(line) {
        return EnvLine::KeyValue(KeyValueLine {
            original: line.to_string(),
            key,
            value,
        });
    }

    EnvLine::Other(line.to_string())
}

pub fn parse_key_value(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    let equals_idx = trimmed.find('=')?;
    let key = trimmed[..equals_idx].trim();
    let value = trimmed[equals_idx + 1..].trim();

    if !is_valid_env_key(key) {
        return None;
    }

    Some((key.to_string(), strip_matching_quotes(value).to_string()))
}

fn is_valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first == '_' || first.is_ascii_uppercase() => {}
        _ => return false,
    }

    chars.all(|ch| ch == '_' || ch.is_ascii_uppercase() || ch.is_ascii_digit())
}

fn strip_matching_quotes(value: &str) -> &str {
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        let first = bytes[0];
        let last = *bytes.last().unwrap_or(&0);
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &value[1..value.len() - 1];
        }
    }

    value
}

pub fn parse_env_content(content: &str) -> Vec<EnvLine> {
    content.lines().map(parse_env_line).collect()
}

pub fn read_env_values(path: &Path) -> AppResult<HashMap<String, String>> {
    let content = fs::read_to_string(path)?;
    let mut values = HashMap::new();

    for line in parse_env_content(&content) {
        if let EnvLine::KeyValue(entry) = line {
            values.insert(entry.key, entry.value);
        }
    }

    Ok(values)
}

pub fn update_env_file(path: &Path, updates: &HashMap<String, String>) -> AppResult<()> {
    let content = fs::read_to_string(path)?;
    let line_ending = detect_line_ending(&content).as_str();
    let mut updated = HashSet::new();
    let mut output_lines = Vec::new();

    for raw_line in content.lines() {
        match parse_env_line(raw_line) {
            EnvLine::KeyValue(line) => {
                if let Some(new_value) = updates.get(&line.key) {
                    output_lines.push(format!("{}={}", line.key, new_value));
                    updated.insert(line.key);
                } else {
                    output_lines.push(line.original);
                }
            }
            EnvLine::Blank(raw) | EnvLine::Comment(raw) | EnvLine::Other(raw) => {
                output_lines.push(raw);
            }
        }
    }

    for (key, value) in updates {
        if !updated.contains(key) {
            output_lines.push(format!("{key}={value}"));
        }
    }

    let trailing_newline = content.ends_with("\r\n") || content.ends_with('\n');
    let mut output = output_lines.join(line_ending);
    if trailing_newline || !output.is_empty() {
        output.push_str(line_ending);
    }
    fs::write(path, output)?;
    Ok(())
}

pub fn initialize_env_file(example_path: &Path, env_path: &Path, db_port: u16) -> AppResult<()> {
    if env_path.exists() {
        return Ok(());
    }

    if let Some(parent) = env_path.parent() {
        fs::create_dir_all(parent)?;
    }

    fs::copy(example_path, env_path)?;

    let mut updates = HashMap::new();
    updates.insert(ENCRYPTION_KEY.to_string(), generate_encryption_key());
    updates.insert(
        "SURREAL_URL".to_string(),
        format!("ws://127.0.0.1:{db_port}/rpc"),
    );
    updates.insert("SURREAL_USER".to_string(), "root".to_string());
    updates.insert("SURREAL_PASSWORD".to_string(), "root".to_string());
    updates.insert("SURREAL_NAMESPACE".to_string(), "open_notebook".to_string());
    updates.insert("SURREAL_DATABASE".to_string(), "open_notebook".to_string());

    update_env_file(env_path, &updates)
}

pub fn refresh_surreal_url(env_path: &Path, db_port: u16) -> AppResult<()> {
    let mut updates = HashMap::new();
    updates.insert(
        "SURREAL_URL".to_string(),
        format!("ws://127.0.0.1:{db_port}/rpc"),
    );
    update_env_file(env_path, &updates)
}

pub fn validate_encryption_key(values: &HashMap<String, String>) -> AppResult<()> {
    let Some(value) = values.get(ENCRYPTION_KEY) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "OPEN_NOTEBOOK_ENCRYPTION_KEY is missing",
        )
        .into());
    };

    if value.trim().is_empty() || value.trim() == ENCRYPTION_KEY_PLACEHOLDER {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "OPEN_NOTEBOOK_ENCRYPTION_KEY is empty or still set to the placeholder value",
        )
        .into());
    }

    Ok(())
}

pub fn generate_encryption_key() -> String {
    rand::thread_rng()
        .sample_iter(rand::distributions::Uniform::new(0u8, 16))
        .take(32)
        .map(|value| format!("{value:x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    use tempfile::tempdir;

    #[test]
    fn parse_env_line_classifies_supported_shapes() {
        assert!(matches!(parse_env_line("   "), EnvLine::Blank(_)));
        assert!(matches!(parse_env_line("  # comment"), EnvLine::Comment(_)));
        assert!(matches!(
            parse_env_line("OPENAI_API_KEY=\"abc\""),
            EnvLine::KeyValue(KeyValueLine { key, value, .. }) if key == "OPENAI_API_KEY" && value == "abc"
        ));
        assert!(matches!(parse_env_line("not valid"), EnvLine::Other(_)));
    }

    #[test]
    fn update_env_file_preserves_comments_and_line_endings() {
        let dir = tempdir().unwrap();
        let env_path = dir.path().join(".env");
        fs::write(
            &env_path,
            "# comment\r\nOPENAI_API_KEY=keep-me\r\nSURREAL_URL=old\r\n",
        )
        .unwrap();

        let mut updates = HashMap::new();
        updates.insert(
            "SURREAL_URL".to_string(),
            "ws://127.0.0.1:5000/rpc".to_string(),
        );
        updates.insert("NEW_KEY".to_string(), "value".to_string());
        update_env_file(&env_path, &updates).unwrap();

        let output = fs::read_to_string(&env_path).unwrap();
        assert!(output.contains("# comment\r\n"));
        assert!(output.contains("OPENAI_API_KEY=keep-me\r\n"));
        assert!(output.contains("SURREAL_URL=ws://127.0.0.1:5000/rpc\r\n"));
        assert!(output.contains("NEW_KEY=value\r\n"));
        assert!(output.contains("\r\n"));
    }

    #[test]
    fn initialize_env_file_populates_required_values() {
        let dir = tempdir().unwrap();
        let example = dir.path().join(".env.example");
        let env = dir.path().join(".env");
        fs::write(
            &example,
            "OPEN_NOTEBOOK_ENCRYPTION_KEY=change-me-to-a-secret-string\nOPENAI_API_KEY=\n",
        )
        .unwrap();

        initialize_env_file(&example, &env, 12345).unwrap();
        let values = read_env_values(&env).unwrap();

        assert_eq!(
            values.get("SURREAL_URL"),
            Some(&"ws://127.0.0.1:12345/rpc".to_string())
        );
        assert_eq!(values.get("SURREAL_USER"), Some(&"root".to_string()));
        assert_eq!(
            values
                .get(ENCRYPTION_KEY)
                .map(|value| value.len())
                .unwrap_or_default(),
            32
        );
        validate_encryption_key(&values).unwrap();
    }
}
