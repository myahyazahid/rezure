//! Keeps secrets out of everything an AI app reads over MCP, and out of the
//! call history: passwords, tokens, keys and the password part of a
//! connection string.
//!
//! Applied at one point in `server` — every tool result, error message and
//! resource, and every argument written to the history — so no tool can
//! forget it. It works on text and JSON as they are, not on what a tool
//! meant to send, which is the point: a log line or an `.env` value a tool
//! passes through untouched is caught here all the same.
//!
//! What's caught:
//! - `KEY=value` and `KEY: value` lines (`.env`, `my.ini`, a log) whose key
//!   names a secret — see [`is_secret_key`];
//! - `key=value;` pairs in a connection string (`Password=…;`, `PWD=…;`);
//! - the password in a URL or DSN: `mysql://user:pass@host` →
//!   `mysql://user:[redacted]@host`;
//! - in JSON, the value of any field whose name names a secret.

use serde_json::Value;

/// What a hidden value is replaced with.
pub const REDACTED: &str = "[redacted]";

/// Whether a key or field name says its value is a secret: it contains
/// `password`, `passwd`, `pwd`, `secret`, `token`, `key` (`APP_KEY`,
/// `api_key`, `AWS_SECRET_ACCESS_KEY`), `credential` or `auth`, ignoring
/// case. Broad on purpose: hiding a harmless value costs a little, leaking a
/// real one can't be undone.
pub fn is_secret_key(key: &str) -> bool {
    let key = key.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    const MARKERS: &[&str] = &[
        "password",
        "passwd",
        "secret",
        "token",
        "credential",
        "auth",
        "private",
    ];
    MARKERS.iter().any(|marker| key.contains(marker))
        || key == "pwd"
        || key.ends_with("_pwd")
        || key == "key"
        || key.ends_with("key")
        || key.ends_with("_key")
        || key.starts_with("key_")
}

/// `text` with every secret in it replaced by [`REDACTED`].
pub fn text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(&line_without_secrets(line));
    }
    out
}

/// `value` with every secret in it replaced: the value of a field whose
/// name is a secret's, and secrets inside any string — see [`text`].
pub fn value(value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(text(&s)),
        Value::Array(items) => Value::Array(items.into_iter().map(self::value).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, field)| {
                    let hidden =
                        is_secret_key(&key) && !matches!(field, Value::Null | Value::Bool(_));
                    let field = if hidden {
                        Value::String(REDACTED.to_string())
                    } else {
                        self::value(field)
                    };
                    (key, field)
                })
                .collect(),
        ),
        other => other,
    }
}

/// One line, its secrets hidden: the URL passwords anywhere in it, then a
/// `key=value` or `key: value` whose key is a secret's, then `;`-separated
/// connection-string pairs.
fn line_without_secrets(line: &str) -> String {
    let line = url_passwords_hidden(line);
    // A connection string: several `key=value` pairs, each hidden on its own
    // so the pairs after a password survive. One `=` with a `;` in its value
    // (`DB_PASSWORD=ab;cd`) is an assignment, hidden whole.
    if line.contains(';') && line.matches('=').count() > 1 {
        return line
            .split(';')
            .map(|pair| assignment_hidden(pair).unwrap_or_else(|| pair.to_string()))
            .collect::<Vec<_>>()
            .join(";");
    }
    assignment_hidden(&line).unwrap_or(line)
}

/// `key = value` or `key: value` with a secret's key, its value hidden and
/// everything around it kept (indentation, `export `, the separator, an
/// inline `# comment` is hidden with it). `None` when the line isn't one.
fn assignment_hidden(line: &str) -> Option<String> {
    // Every `=` and `:` is a candidate, not just the first: in a log line
    // the first `:` is usually the time (`10:00:00 … password: x`).
    for (separator, _) in line.match_indices(['=', ':']) {
        let (head, rest) = line.split_at(separator);
        // The word right before the separator is the key: `DB_PASSWORD`,
        // `export API_TOKEN `, `"password"`, or the last word of prose
        // ("access denied, password: …").
        let key = head
            .trim_end()
            .rsplit(|c: char| c.is_whitespace() || ",[(;&?=:".contains(c))
            .next()
            .unwrap_or_default();
        if !is_secret_key(key) {
            continue;
        }
        let value = rest[1..].trim();
        if value.is_empty() || value == REDACTED || value.starts_with("//") {
            // Nothing to hide, already hidden, or a URL's `scheme://` after
            // a `password:`-ish word, which the URL pass handled.
            continue;
        }
        let separator_char = &rest[..1];
        let spacing = if rest[1..].starts_with(' ') { " " } else { "" };
        return Some(format!("{head}{separator_char}{spacing}{REDACTED}"));
    }
    None
}

/// Every `scheme://user:password@` in `line`, its password hidden.
fn url_passwords_hidden(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find("://") {
        let (before, after) = rest.split_at(start + 3);
        out.push_str(before);
        // The authority ends at the first `/`, `?`, `#` or whitespace.
        let end = after
            .find(|c: char| c == '/' || c == '?' || c == '#' || c.is_whitespace())
            .unwrap_or(after.len());
        let authority = &after[..end];
        match authority.rfind('@') {
            Some(at) => {
                let userinfo = &authority[..at];
                match userinfo.find(':') {
                    Some(colon) if colon + 1 < userinfo.len() => {
                        out.push_str(&userinfo[..=colon]);
                        out.push_str(REDACTED);
                        out.push_str(&authority[at..]);
                    }
                    _ => out.push_str(authority),
                }
            }
            None => out.push_str(authority),
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn env_secrets_are_hidden_and_the_rest_kept() {
        let env = "APP_NAME=Shop\nAPP_KEY=base64:abc123\nDB_HOST=127.0.0.1\nDB_PASSWORD=hunter2\n\
                   MAIL_PASSWORD=\nAWS_SECRET_ACCESS_KEY=xyz\nexport STRIPE_TOKEN = sk_live_1";
        let hidden = text(env);

        assert!(hidden.contains("APP_NAME=Shop"), "{hidden}");
        assert!(hidden.contains("DB_HOST=127.0.0.1"), "{hidden}");
        assert!(hidden.contains("APP_KEY=[redacted]"), "{hidden}");
        assert!(hidden.contains("DB_PASSWORD=[redacted]"), "{hidden}");
        // Empty stays empty: there was nothing to hide.
        assert!(hidden.contains("MAIL_PASSWORD="), "{hidden}");
        assert!(
            hidden.contains("AWS_SECRET_ACCESS_KEY=[redacted]"),
            "{hidden}"
        );
        assert!(
            hidden.contains("export STRIPE_TOKEN = [redacted]"),
            "{hidden}"
        );
        for secret in ["abc123", "hunter2", "xyz", "sk_live_1"] {
            assert!(!hidden.contains(secret), "{secret} leaked: {hidden}");
        }
    }

    #[test]
    fn a_dsn_keeps_everything_but_its_password() {
        assert_eq!(
            text("connecting to mysql://root:s3cret@127.0.0.1:3306/shop failed"),
            "connecting to mysql://root:[redacted]@127.0.0.1:3306/shop failed"
        );
        assert_eq!(
            text("postgres://app:p%40ss@db/x?sslmode=disable"),
            "postgres://app:[redacted]@db/x?sslmode=disable"
        );
        // No password, nothing to hide.
        assert_eq!(text("https://example.test/a@b"), "https://example.test/a@b");
        assert_eq!(text("redis://user@cache:6379"), "redis://user@cache:6379");
    }

    #[test]
    fn connection_string_pairs_and_ini_lines_are_hidden() {
        assert_eq!(
            text("Server=(localdb)\\Rezure;Database=shop;User Id=sa;Password=Pa55;Encrypt=no"),
            "Server=(localdb)\\Rezure;Database=shop;User Id=sa;Password=[redacted];Encrypt=no"
        );
        assert_eq!(text("PWD=abc;UID=me"), "PWD=[redacted];UID=me");
        assert_eq!(text("  password = root  "), "  password = [redacted]");
        assert_eq!(text("port=3306"), "port=3306");
    }

    #[test]
    fn a_log_line_with_a_password_is_hidden() {
        let line = "2026-12-01 10:00:00 [Warning] Access denied, password: letmein";
        let hidden = text(line);
        assert!(!hidden.contains("letmein"), "{hidden}");
    }

    #[test]
    fn json_fields_named_like_secrets_are_hidden_everywhere() {
        let hidden = value(json!({
            "name": "staging",
            "password": "pa55",
            "hasPassword": true,
            "nested": [{ "apiKey": "k-1", "dsn": "mysql://u:p@h/db" }],
            "token": null,
        }));
        assert_eq!(
            hidden,
            json!({
                "name": "staging",
                "password": "[redacted]",
                // A yes/no about a secret isn't the secret.
                "hasPassword": true,
                "nested": [{ "apiKey": "[redacted]", "dsn": "mysql://u:[redacted]@h/db" }],
                "token": null,
            })
        );
    }

    #[test]
    fn ordinary_words_are_not_mistaken_for_secrets() {
        for key in [
            "DB_HOST",
            "port",
            "monkey_count",
            "keyboard",
            "authorized_by_rezure",
        ] {
            let expect = matches!(key, "authorized_by_rezure");
            assert_eq!(is_secret_key(key), expect, "{key}");
        }
        assert!(is_secret_key("APP_KEY"));
        assert!(is_secret_key("apikey"));
        assert!(is_secret_key("DB_PWD"));
    }
}
