//! Removes secrets from text before a model sees it.
//!
//! This cannot recognise every secret. It covers values that are named as one,
//! logins in addresses and headers, private keys, and keys of known services.
//! In doubt it removes too much.

use std::{ops::Range, sync::LazyLock};

use regex_lite::{Captures, Regex};

/// What stands in place of a secret. A plain word, so a command that still
/// contains it does nothing surprising.
pub const MARK: &str = "REDACTED";

/// Names of values that are secret, anywhere in a longer name.
const NAMES: &str = "password|passwd|passphrase|passcode|secret|credentials?|\
    (?:api|access|private|encryption|signing|account|auth)[_-]?key";

/// A value in quotes, in quotes that never close, or a single word. Quotes may
/// be escaped, as in JSON inside a string.
const VALUE: &str = r#"\\*"(?:[^"\\\r\n]|\\.)*"|\\*'(?:[^'\\\r\n]|\\.)*'|\\*["'][^\r\n]*|[^\s"']+"#;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid pattern")
}

/// Whole matches that are secret, except for groups named `before` and `after`.
static SECRETS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // Private keys, also when the start or the end is missing.
        r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY[A-Z ]*-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY[A-Z ]*-----|\z)",
        r"(?:[A-Za-z0-9+/=]{16,}\s+)*(?:[A-Za-z0-9+/=]+\s+)?-----END [A-Z0-9 ]*PRIVATE KEY[A-Z ]*-----",
        // Headers.
        r#"(?i)(?P<before>\b(?:(?:proxy-)?authorization|(?:set-)?cookie)\\*["']?[ \t]*[:=][ \t]*\\*["']?)[^\s"'][^\r\n"']*"#,
        r"(?P<before>\b[Bb](?i:earer)[ \t]+)[A-Za-z0-9._~+/=-]*[0-9][A-Za-z0-9._~+/=-]*",
        r"(?P<before>\b[Bb](?i:earer)[ \t]+)[A-Za-z0-9._~+/=-]{16,}",
        // Addresses with a login, also with a raw `@` or `/` in the password.
        r#"(?P<before>[A-Za-z][A-Za-z0-9+.-]*://)[^\s/:@"'<>]*:[^\s"'<>]+(?P<after>@[^\s"'<>@]+)"#,
        r#"(?P<before>[A-Za-z][A-Za-z0-9+.-]*://)[^\s/"'<>]+(?P<after>@)"#,
        // JSON web tokens, then keys known by their beginning.
        r"eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}(?:\.[A-Za-z0-9_-]*)?",
        r"gh[pousr]_[A-Za-z0-9]{4,}|github_pat_[A-Za-z0-9_]{4,}|glpat-[A-Za-z0-9_-]{4,}",
        r"\bsk-(?:proj|ant|svcacct|admin|or)-[A-Za-z0-9_-]+|\bsk-[A-Za-z0-9_-]{16,}",
        r"\b(?:AKIA|ASIA|ABIA|ACCA)[A-Z0-9]{12,}",
        r"\bxox[a-z]-[A-Za-z0-9-]{4,}|\bxapp-[A-Za-z0-9-]{4,}",
        r"(?P<before>hooks\.slack\.com/[a-z]+/)[A-Za-z0-9/_-]+",
        r"AIza[A-Za-z0-9_-]{20,}|\bya29\.[A-Za-z0-9_-]+|GOCSPX-[A-Za-z0-9_-]+",
        r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{4,}|\bnpm_[A-Za-z0-9]{20,}|\bhf_[A-Za-z0-9]{20,}",
        // Logins given as options.
        r#"(?P<before>\b(?:curl|wget|http)\b[^\r\n|;&]*?[ \t](?:-u|--user|--proxy-user)[ \t=]*["']?[^\s:"']+:)[^\s"']+"#,
        r#"(?P<before>\b(?:mysql[a-z]*|mariadb[a-z-]*)\b[^\r\n|;&]*?[ \t]-p)[^\s]+"#,
        r"(?P<before>\bsshpass[ \t]+-p[ \t]*)\S+",
        r"(?P<before>\bredis-cli\b[^\r\n|;&]*?[ \t]-a[ \t]+)\S+",
        // Elements, as in Maven settings.
        r"(?P<before><[A-Za-z:._-]*(?i:password|passphrase|secret|token|key)>)[^<\s][^<]*(?P<after></)",
    ]
    .iter()
    .map(|pattern| regex(pattern))
    .collect()
});

/// `name=value` and `"name": "value"`, where the name says it is secret.
/// `token` has to end a word, so that `tokenizer` and `tokens` are not secret.
static PAIR: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        "(?P<name>[A-Za-z0-9_.-]*(?:(?i:{NAMES})[A-Za-z0-9_.-]*\
         |(?i:token)(?:[_.A-Z0-9-][A-Za-z0-9_.-]*)?|[_-](?i:pwd|pass))|\\b(?:pwd|Pwd|pass))\
         (?P<between>\\\\*[\"'`]?[ \\t]*(?::=|=>|[:=])[ \\t]*)(?P<value>{VALUE})"
    ))
});

/// `--password value`.
static OPTION: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        "(?P<name>[ \\t]--?[A-Za-z0-9-]*(?i:{NAMES}|token))(?P<between>[ \\t]+)(?P<value>{VALUE})"
    ))
});

/// `the password is hunter2`: only a value that looks made up.
static PHRASE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        "\\b(?P<name>(?i:{NAMES}|token))(?P<between>(?: is| was| of)?[ \\t]+[\"'`]?)\
         (?P<value>[A-Za-z0-9!@#$%^&*._~+/=-]{{6,}})"
    ))
});

/// Text without terminal colours and without the secrets we can recognise.
pub fn redact(text: &str) -> String {
    let mut text = crate::ui::strip_ansi(text);
    for pattern in SECRETS.iter() {
        if pattern.is_match(&text) {
            text = pattern
                .replace_all(&text, |found: &Captures| {
                    let group = |name| found.name(name).map_or("", |part| part.as_str());
                    if group("before").ends_with("://") && found[0].ends_with("://git@") {
                        return found[0].to_owned();
                    }
                    format!("{}{MARK}{}", group("before"), group("after"))
                })
                .into_owned();
        }
    }
    text = replace_values(&text, &PAIR, |value| {
        let word = value.trim_matches(|c: char| !c.is_alphanumeric());
        !word.is_empty() && !STATES.contains(&word.to_ascii_lowercase().as_str())
    });
    text = replace_values(&text, &OPTION, |value| !value.starts_with('-'));
    replace_values(&text, &PHRASE, |value| {
        value.contains(|c: char| c.is_ascii_digit())
            && value.contains(|c: char| c.is_ascii_alphabetic())
    })
}

/// These say something about a secret and are not one.
const STATES: &[&str] = &[
    "true",
    "false",
    "null",
    "none",
    "nil",
    "undefined",
    "required",
    "missing",
    "invalid",
    "expired",
    "incorrect",
    "wrong",
];

/// Replace each value that `is_secret`. If one is not, the search goes on right
/// after its name, because the value can contain a pair itself.
fn replace_values(text: &str, pattern: &Regex, is_secret: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while let Some(found) = pattern.captures_at(text, at) {
        let (Some(name), Some(value)) = (found.name("name"), found.name("value")) else {
            break;
        };
        at = name.end();
        if value.as_str().contains(MARK) || !is_secret(value.as_str()) {
            continue;
        }
        let secret = secret_part(name.as_str(), text, value.range());
        out.push_str(&text[copied..secret.start]);
        out.push_str(MARK);
        copied = secret.end;
        at = secret.end;
    }
    out.push_str(&text[copied..]);
    out
}

/// The value without its quotes. A passphrase can be several words.
fn secret_part(name: &str, text: &str, value: Range<usize>) -> Range<usize> {
    let inner = &text[value.clone()];
    let opening = inner.len() - inner.trim_start_matches('\\').len();
    if let Some(quote) = inner[opening..]
        .chars()
        .next()
        .filter(|c| "\"'".contains(*c))
    {
        let start = value.start + opening + 1;
        let end = if inner.len() > opening + 1 && inner.ends_with(quote) {
            value.start + inner[..inner.len() - 1].trim_end_matches('\\').len()
        } else {
            value.end
        };
        return start..end.max(start);
    }
    if name.to_ascii_lowercase().contains("passphrase") {
        let line = text[value.start..].find(['\r', '\n']);
        return value.start..line.map_or(text.len(), |end| value.start + end);
    }
    value
}

/// The same for every string inside a JSON value.
pub fn redact_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => *text = redact(text),
        serde_json::Value::Array(items) => items.iter_mut().for_each(redact_value),
        serde_json::Value::Object(fields) => fields.values_mut().for_each(redact_value),
        _ => {}
    }
}
