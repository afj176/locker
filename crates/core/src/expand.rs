//! Expand scalar values without evaluating a shell.
use anyhow::{Result, bail, ensure};
pub fn valid_variable(s: &str) -> bool {
    !s.is_empty()
        && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
}

pub fn expand(s: &str, get: &impl Fn(&str) -> Option<String>) -> Result<String> {
    inner(s, get, 0)
}
fn inner(mut s: &str, get: &impl Fn(&str) -> Option<String>, depth: u8) -> Result<String> {
    ensure!(depth < 20, "too many nested substitutions");
    let mut result = String::new();
    while let Some((prefix, rest)) = s.split_once('$') {
        result.push_str(prefix);
        if let Some(tail) = rest.strip_prefix('$') {
            result.push('$');
            s = tail;
            continue;
        }
        let (expr, braced) = if let Some(body) = rest.strip_prefix('{') {
            let mut level = 1;
            let mut end = None;
            for (index, c) in body.char_indices() {
                if c == '{' {
                    level += 1
                }
                if c == '}' {
                    level -= 1;
                    if level == 0 {
                        end = Some(index);
                        break;
                    }
                }
            }
            let Some(end) = end else {
                bail!("unclosed variable expression")
            };
            s = &body[end + 1..];
            (&body[..end], true)
        } else {
            (rest, false)
        };
        let n = expr
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        let key = &expr[..n];
        if !valid_variable(key) {
            ensure!(!braced, "invalid variable name");
            result.push('$');
            s = rest;
            continue;
        }
        let op = if braced {
            &expr[n..]
        } else {
            s = &expr[n..];
            ""
        };
        let value = get(key);
        let present =
            value.is_some() && (!op.starts_with(':') || !value.as_deref().unwrap_or("").is_empty());
        if op.is_empty() {
            result.push_str(&value.unwrap_or_default());
        } else {
            let rule = op.strip_prefix(':').unwrap_or(op);
            match rule.as_bytes().first() {
                Some(b'-') if !present => result.push_str(&inner(&rule[1..], get, depth + 1)?),
                Some(b'?') if !present => bail!("required variable {key} is missing or empty"),
                Some(b'-' | b'?') => result.push_str(&value.unwrap_or_default()),
                Some(b'+') if present => result.push_str(&inner(&rule[1..], get, depth + 1)?),
                Some(b'+') => {}
                _ => bail!("unsupported substitution for {key}"),
            }
        }
        ensure!(
            result.len() <= 2 * 1024 * 1024,
            "expanded value is too large"
        );
    }
    result.push_str(s);
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn substitutions_are_lazy_and_preserve_literal_dollars() {
        let lookup = |s: &str| match s {
            "A" => Some("red".into()),
            "B" => Some("".into()),
            _ => None,
        };
        assert_eq!(
            expand(
                "$A/$B/${B-v}/${B:-v}/${B+y}/${B:+x}/$$FOO/${X:-${A}}/${A:-${X?}}",
                &lookup
            )
            .unwrap(),
            "red///v/y//$FOO/red/red"
        );
        assert!(expand("${B:?missing}", &lookup).is_err());
        assert!(expand("${oops", &lookup).is_err());
    }
}
