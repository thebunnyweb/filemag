//! The trace filter: `claude op:write,del ~/.ssh is:sensitive app:"Claude Code"`.
//! Every term must match. Plain words match the app, via chain or path.

use crate::event::Op;
use crate::live::Row;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Filter {
    pub ops: Vec<Op>,
    pub apps: Vec<String>,
    pub words: Vec<String>,
    pub sensitive_only: bool,
}

impl Filter {
    /// `home` turns `~/.ssh` into the full path, which is how rows store it.
    pub fn parse(text: &str, home: &str) -> Filter {
        let mut f = Filter::default();
        for tok in tokens(text) {
            let low = tok.to_lowercase();
            if let Some(list) = low.strip_prefix("op:") {
                f.ops.extend(list.split(',').filter_map(op_named));
            } else if let Some(app) = low.strip_prefix("app:") {
                if !app.is_empty() {
                    f.apps.push(app.to_string());
                }
            } else if matches!(low.as_str(), "is:sensitive" | "is:secret" | "⚠" | "!") {
                f.sensitive_only = true;
            } else if let Some(rest) = low.strip_prefix('~') {
                f.words.push(format!("{}{rest}", home.to_lowercase()));
            } else {
                f.words.push(low);
            }
        }
        f
    }

    pub fn is_empty(&self) -> bool {
        *self == Filter::default()
    }

    pub fn matches(&self, r: &Row) -> bool {
        if self.sensitive_only && r.sensitive.is_none() {
            return false;
        }
        if !self.ops.is_empty() && !self.ops.contains(&r.op) {
            return false;
        }
        let app = r.app.to_lowercase();
        if !self.apps.is_empty() && !self.apps.iter().any(|a| app.contains(a.as_str())) {
            return false;
        }
        if self.words.is_empty() {
            return true;
        }
        let hay = format!("{app}\n{}\n{}\n{}", r.via, r.path, r.dest.as_deref().unwrap_or("")).to_lowercase();
        self.words.iter().all(|w| hay.contains(w.as_str()))
    }
}

fn op_named(s: &str) -> Option<Op> {
    Some(match s.trim() {
        "read" | "r" => Op::Read,
        "write" | "w" => Op::Write,
        "new" | "create" | "n" => Op::Create,
        "mv" | "rename" | "move" | "m" => Op::Rename,
        "del" | "delete" | "rm" | "d" => Op::Delete,
        "link" => Op::Link,
        "list" | "ls" => Op::List,
        _ => return None,
    })
}

/// Split on spaces, keeping "quoted parts" together: app:"Claude Code".
fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(app: &str, op: Op, path: &str, sensitive: Option<&'static str>) -> Row {
        Row {
            seq: 0,
            time: String::new(),
            app: app.into(),
            via: "zsh → git".into(),
            op,
            path: path.into(),
            dest: None,
            sensitive,
            pid: 1,
            count: 1,
            first: 0.0,
            last: 0.0,
        }
    }

    #[test]
    fn parses_terms() {
        let f = Filter::parse(r#"app:"Claude Code" op:write,del is:sensitive .ssh"#, "/Users/x");
        assert_eq!(f.apps, vec!["claude code"]);
        assert_eq!(f.ops, vec![Op::Write, Op::Delete]);
        assert!(f.sensitive_only);
        assert_eq!(f.words, vec![".ssh"]);
        assert!(Filter::parse("  ", "/Users/x").is_empty());
    }

    const H: &str = "/Users/x";

    #[test]
    fn all_terms_must_match() {
        let r = row("Claude Code", Op::Write, "/Users/x/p/src/main.rs", None);
        assert!(Filter::parse("claude main.rs", H).matches(&r));
        assert!(Filter::parse("op:w app:claude", H).matches(&r));
        assert!(Filter::parse("git", H).matches(&r), "via chain is searched");
        assert!(!Filter::parse("op:read", H).matches(&r));
        assert!(!Filter::parse("claude cursor", H).matches(&r));
        assert!(!Filter::parse("is:sensitive", H).matches(&r));
        assert!(Filter::parse("!", H).matches(&row("py", Op::Read, "/Users/x/.ssh/id", Some("ssh keys"))));
        assert!(Filter::parse("~/.ssh", H).matches(&row("py", Op::Read, "/Users/x/.ssh/id", None)));
        assert!(!Filter::parse("~/.ssh", H).matches(&row("py", Op::Read, "/Users/y/.ssh/id", None)));
    }
}
