# Spec: Configuration Management

---

## Overview

Open Notebook is configured via a `.env` file. The launcher owns the lifecycle of
this file: it creates it on first run, selectively updates dynamic values on every
launch, and passes all values to child processes as environment variables.

The user is free to edit this file to add AI provider API keys and other settings.
The launcher must **never** overwrite user-edited values.

**Location:** `{app_data}/config/.env`

---

## First-run initialization

Triggered when `{app_data}/config/.env` does not exist.

1. Copy `{source_dir}/.env.example` to `{app_data}/config/.env`.
2. Generate a 32-character hex encryption key using the `rand` crate:
   ```rust
   use rand::Rng;
   let key: String = rand::thread_rng()
       .sample_iter(&rand::distributions::Uniform::new(0u8, 16))
       .take(32)
       .map(|b| format!("{:x}", b))
       .collect();
   ```
3. Apply the following key updates (see "selective update algorithm" below):

| Key | Value |
|-----|-------|
| `OPEN_NOTEBOOK_ENCRYPTION_KEY` | Generated 32-char hex key |
| `SURREAL_URL` | `ws://127.0.0.1:{db_port}/rpc` (current session port) |
| `SURREAL_USER` | `root` |
| `SURREAL_PASSWORD` | `root` |
| `SURREAL_NAMESPACE` | `open_notebook` |
| `SURREAL_DATABASE` | `open_notebook` |

4. Write the updated file back.

---

## Every-launch updates

On every launch, after port allocation, before spawning services:

1. Read `{app_data}/config/.env`.
2. Update only `SURREAL_URL` with `ws://127.0.0.1:{db_port}/rpc` using the current
   session's `db_port`.
3. Write the file back.

All other keys (user-added API keys, comments, blank lines) are preserved exactly
as-is.

---

## Selective update algorithm

The `.env` file is parsed and written back using **pure Rust string operations**.
No external tools (`sed`, `awk`, etc.) are used. No third-party `.env` mutation
library is used.

### Line types

```
Line =
  | Blank                     // empty or whitespace-only
  | Comment(text)             // starts with '#' (after optional whitespace)
  | KeyValue(key, value)      // KEY=value or KEY="value" or KEY='value'
  | Other(raw)                // malformed lines; preserved as-is
```

### Parse rules

- Trim leading/trailing whitespace per line before classifying.
- A `KeyValue` line matches the pattern `^\s*([A-Z_][A-Z0-9_]*)\s*=(.*)$`.
- The value portion may be:
  - Unquoted: everything after `=` (trimmed)
  - Double-quoted: `"..."` (preserve quotes in file)
  - Single-quoted: `'...'` (preserve quotes in file)
- Preserve the original line's quoting style and whitespace when not updating.

### Update procedure

```rust
fn update_env_file(path: &Path, updates: &HashMap<&str, &str>) -> Result<()> {
    let content = fs::read_to_string(path)?;
    let mut lines: Vec<String> = Vec::new();
    let mut updated_keys: HashSet<&str> = HashSet::new();

    for line in content.lines() {
        if let Some((key, _val)) = parse_key_value(line) {
            if let Some(new_val) = updates.get(key) {
                lines.push(format!("{}={}", key, new_val));
                updated_keys.insert(key);
                continue;
            }
        }
        lines.push(line.to_string());
    }

    // Append any keys that weren't found (new keys)
    for (key, val) in updates {
        if !updated_keys.contains(key) {
            lines.push(format!("{}={}", key, val));
        }
    }

    // Preserve original line endings (detect from file; default to \n)
    let line_ending = detect_line_ending(&content);
    let output = lines.join(line_ending);
    fs::write(path, output)?;
    Ok(())
}
```

### Line ending preservation

Detect whether the file uses `\r\n` (Windows) or `\n` (Unix) by checking the first
line break found. Write back using the detected line ending. Default to `\n` if the
file is empty or has no line breaks.

---

## Environment variable injection into child processes

When spawning each child process, the launcher:

1. Reads all `KeyValue` lines from `{app_data}/config/.env`.
2. Constructs the child's environment with the base vars (see `specs/process.md`).
3. Adds all key-value pairs from the `.env` file.
4. Overrides with launcher-controlled values (ports, credentials, host settings).

The override order (highest priority last, so it wins):
```
base env (PATH, HOME, TMPDIR)
  +  .env file values
    +  launcher-controlled values (API_PORT, SURREAL_URL, API_RELOAD, etc.)
```

This ensures the user can set arbitrary env vars in `.env` (e.g., `OPENAI_API_KEY`)
while the launcher's dynamic values always take effect.

---

## Keys managed by the launcher

These keys are always set by the launcher and take precedence over `.env` values:

| Key | Set by | Value |
|-----|--------|-------|
| `SURREAL_URL` | launcher | `ws://127.0.0.1:{db_port}/rpc` |
| `SURREAL_USER` | `.env` (init) | `root` |
| `SURREAL_PASSWORD` | `.env` (init) | `root` |
| `SURREAL_NAMESPACE` | `.env` (init) | `open_notebook` |
| `SURREAL_DATABASE` | `.env` (init) | `open_notebook` |
| `API_HOST` | launcher | `127.0.0.1` |
| `API_PORT` | launcher | `{api_port}` |
| `API_RELOAD` | launcher | `false` |
| `PORT` (Next.js) | launcher | `{frontend_port}` |
| `HOSTNAME` (Next.js) | launcher | `127.0.0.1` |
| `INTERNAL_API_URL` | launcher | `http://127.0.0.1:{api_port}` |
| `NODE_ENV` | launcher | `production` |

---

## Keys the user should configure

These keys are left with placeholder or empty values in the initialized `.env`
and the user is expected to fill them in:

| Key | Purpose |
|-----|---------|
| `OPEN_NOTEBOOK_ENCRYPTION_KEY` | Auto-generated on first run; user should not change |
| `OPENAI_API_KEY` | Optional; configure via UI (Settings → API Keys) |
| `ANTHROPIC_API_KEY` | Optional |
| `GOOGLE_API_KEY` | Optional |
| `GROQ_API_KEY` | Optional |
| `OLLAMA_BASE_URL` | Optional; for local Ollama |
| `BASIC_AUTH_USERNAME` | Optional; for password-protecting the UI |
| `BASIC_AUTH_PASSWORD` | Optional |

The full list of supported keys is documented in the upstream
`CONFIGURATION.md` and `.env.example`.

---

## Encryption key validation

Before spawning any services, the launcher must validate that
`OPEN_NOTEBOOK_ENCRYPTION_KEY` is present and non-empty in the `.env` file.

**Validation sequence** (runs after `.env` is loaded, before port allocation):

1. Read `OPEN_NOTEBOOK_ENCRYPTION_KEY` from the parsed `.env` values.
2. If the key is missing, empty, or still set to the `.env.example` placeholder
   value (`change-me-to-a-secret-string`): **refuse to start**.
3. Display an error on the splash page:
   > "Encryption key is missing or invalid. Please check
   > {app_data}/config/.env and ensure OPEN_NOTEBOOK_ENCRYPTION_KEY is set
   > to a secret value."
4. Show Retry/Quit buttons. Retry re-reads the `.env` file (allowing the user to
   fix it without restarting the app).

**Rationale:** Without this key, the upstream API starts but logs a warning. Stored
API credentials in SurrealDB cannot be decrypted, causing silent failures when the
user tries to use AI providers. Validating upfront prevents this.

Note: the first-run initialization (above) auto-generates a 32-char hex key, so
this validation only triggers if the user manually clears it or if initialization
somehow failed.

---

## Resolved decisions

- **Encryption key validation:** Yes — refuse to start if missing or empty.
  Prevents silent data corruption.
- **Key regeneration:** Out of scope for v1. Users can manually edit `.env`.
  Document that changing the key invalidates all stored API credentials in SurrealDB.
