//! Parses what is typed at the `/` search prompt.
//!
//! - `bento/`, `bento/*` or `^bento`: every box in the `bento` group.
//! - `bento/ubuntu*26.04*`: boxes in `bento` whose name matches the glob.
//! - `*/ubuntu*26.04*` or `ubuntu*26.04*`: registry search, then the glob.
//! - `bento/ubuntu-26.04`: jump straight to that box.
//! - anything else: plain registry search.
//!
//! Globs use `*` (any run of characters) and `?` (one character) and ignore case.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchIntent {
    /// Free-text registry search.
    Text(String),
    /// Open one box page, `user/name`.
    Jump(String),
    /// List every box of `user`, keeping the tags that match `glob`, if any.
    Group { user: String, glob: Option<String> },
    /// Registry search for `query`, keeping the tags that match `glob`.
    Glob { query: String, glob: String },
}

fn is_wild(s: &str) -> bool {
    s.contains(['*', '?'])
}

/// The literal pieces of a glob, joined by spaces, to send as a search query.
fn literals(glob: &str) -> String {
    glob.split(['*', '?', '/'])
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_search(input: &str) -> SearchIntent {
    let mut s = input.trim();
    if let Some(rest) = s.strip_prefix('^') {
        let rest = rest.trim();
        if !rest.is_empty() && !rest.contains(['/', ' ']) && !is_wild(rest) {
            return SearchIntent::Group {
                user: rest.to_string(),
                glob: None,
            };
        }
        s = rest;
    }
    if s.contains(' ') {
        return SearchIntent::Text(s.to_string());
    }
    if let Some((user, name)) = s.split_once('/')
        && !name.contains('/')
    {
        if !user.is_empty() && !is_wild(user) {
            return if name.is_empty() || name == "*" {
                SearchIntent::Group {
                    user: user.to_string(),
                    glob: None,
                }
            } else if is_wild(name) {
                SearchIntent::Group {
                    user: user.to_string(),
                    glob: Some(s.to_string()),
                }
            } else {
                SearchIntent::Jump(s.to_string())
            };
        }
        let user = if user.is_empty() { "*" } else { user };
        return SearchIntent::Glob {
            query: literals(name),
            glob: format!("{user}/{name}"),
        };
    }
    if is_wild(s) {
        return SearchIntent::Glob {
            query: literals(s),
            glob: format!("*/{s}"),
        };
    }
    SearchIntent::Text(s.to_string())
}

/// Case-insensitive match of the whole `text` against `glob`.
pub fn glob_match(glob: &str, text: &str) -> bool {
    let p: Vec<char> = glob.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(user: &str, glob: Option<&str>) -> SearchIntent {
        SearchIntent::Group {
            user: user.into(),
            glob: glob.map(Into::into),
        }
    }

    #[test]
    fn parses_groups() {
        assert_eq!(parse_search("bento/"), group("bento", None));
        assert_eq!(parse_search("bento/*"), group("bento", None));
        assert_eq!(parse_search("^bento"), group("bento", None));
        assert_eq!(parse_search(" ^ bento "), group("bento", None));
        assert_eq!(
            parse_search("bento/ubuntu*26.04*"),
            group("bento", Some("bento/ubuntu*26.04*"))
        );
        assert_eq!(
            parse_search("^generic/debian*"),
            group("generic", Some("generic/debian*"))
        );
    }

    #[test]
    fn parses_jumps_globs_and_text() {
        assert_eq!(
            parse_search("bento/ubuntu-26.04"),
            SearchIntent::Jump("bento/ubuntu-26.04".into())
        );
        assert_eq!(
            parse_search("ubuntu*26.04*"),
            SearchIntent::Glob {
                query: "ubuntu 26.04".into(),
                glob: "*/ubuntu*26.04*".into()
            }
        );
        assert_eq!(
            parse_search("*/ubuntu*"),
            SearchIntent::Glob {
                query: "ubuntu".into(),
                glob: "*/ubuntu*".into()
            }
        );
        assert_eq!(parse_search("ubuntu"), SearchIntent::Text("ubuntu".into()));
        assert_eq!(
            parse_search("ubuntu 26.04"),
            SearchIntent::Text("ubuntu 26.04".into())
        );
        assert_eq!(parse_search(""), SearchIntent::Text(String::new()));
    }

    #[test]
    fn globs() {
        assert!(glob_match("bento/ubuntu*26.04*", "bento/ubuntu-26.04"));
        assert!(glob_match(
            "bento/ubuntu*26.04*",
            "Bento/Ubuntu-26.04-arm64"
        ));
        assert!(!glob_match("bento/ubuntu*26.04*", "bento/ubuntu-24.04"));
        assert!(glob_match("*/debian-1?", "generic/debian-12"));
        assert!(!glob_match("*/debian-1?", "generic/debian-120"));
        assert!(glob_match("*", ""));
        assert!(!glob_match("a", ""));
    }
}
