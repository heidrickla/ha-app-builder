//! The preview's expression language: numbers, state keys, arithmetic, comparisons, logic, a
//! ternary and a few functions. The demo evaluates it; this side only parses it and lists the
//! state keys it names, so the checker can prove every key exists.

use std::collections::BTreeSet;

const FUNCTIONS: &[(&str, usize, usize)] = &[
    ("min", 1, 8),
    ("max", 1, 8),
    ("round", 1, 2),
    ("floor", 1, 1),
    ("ceil", 1, 1),
    ("abs", 1, 1),
];

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num,
    Ident(String),
    Op(&'static str),
}

const OPS: &[&str] = &[
    "<=", ">=", "==", "!=", "&&", "||", "+", "-", "*", "/", "%", "(", ")", "<", ">", "!", "?", ":",
    ",",
];

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let mut out = Vec::new();
    let b = src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let start = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            src[start..i]
                .parse::<f64>()
                .map_err(|_| format!("bad number `{}`", &src[start..i]))?;
            out.push(Tok::Num);
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(src[start..i].to_string()));
        } else if let Some(op) = OPS.iter().find(|op| src[i..].starts_with(**op)) {
            out.push(Tok::Op(op));
            i += op.len();
        } else {
            return Err(format!("unexpected `{}`", &src[i..=i]));
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    names: BTreeSet<String>,
}

impl Parser {
    fn peek_op(&self, op: &str) -> bool {
        matches!(self.toks.get(self.pos), Some(Tok::Op(o)) if *o == op)
    }
    fn eat_op(&mut self, op: &str) -> bool {
        let hit = self.peek_op(op);
        if hit {
            self.pos += 1;
        }
        hit
    }
    fn expect_op(&mut self, op: &str) -> Result<(), String> {
        if self.eat_op(op) {
            Ok(())
        } else {
            Err(format!("expected `{op}`"))
        }
    }
    fn ternary(&mut self) -> Result<(), String> {
        self.binary(0)?;
        if self.eat_op("?") {
            self.ternary()?;
            self.expect_op(":")?;
            self.ternary()?;
        }
        Ok(())
    }
    fn binary(&mut self, level: usize) -> Result<(), String> {
        const LEVELS: &[&[&str]] = &[
            &["||"],
            &["&&"],
            &["<", "<=", ">", ">=", "==", "!="],
            &["+", "-"],
            &["*", "/", "%"],
        ];
        if level == LEVELS.len() {
            return self.unary();
        }
        self.binary(level + 1)?;
        while LEVELS[level].iter().any(|op| self.peek_op(op)) {
            self.pos += 1;
            self.binary(level + 1)?;
        }
        Ok(())
    }
    fn unary(&mut self) -> Result<(), String> {
        if self.eat_op("-") || self.eat_op("!") {
            return self.unary();
        }
        self.primary()
    }
    fn primary(&mut self) -> Result<(), String> {
        match self.toks.get(self.pos).cloned() {
            Some(Tok::Num) => {
                self.pos += 1;
                Ok(())
            }
            Some(Tok::Ident(name)) => {
                self.pos += 1;
                if self.eat_op("(") {
                    let (_, lo, hi) = FUNCTIONS
                        .iter()
                        .find(|(f, _, _)| *f == name)
                        .ok_or_else(|| format!("unknown function `{name}`"))?;
                    let mut args = 0;
                    if !self.eat_op(")") {
                        loop {
                            self.ternary()?;
                            args += 1;
                            if self.eat_op(")") {
                                break;
                            }
                            self.expect_op(",")?;
                        }
                    }
                    if args < *lo || args > *hi {
                        return Err(format!("`{name}` takes {lo} to {hi} arguments, got {args}"));
                    }
                } else if name == "true" || name == "false" {
                } else {
                    self.names.insert(name);
                }
                Ok(())
            }
            Some(Tok::Op("(")) => {
                self.pos += 1;
                self.ternary()?;
                self.expect_op(")")
            }
            Some(t) => Err(format!("unexpected {t:?}")),
            None => Err("unexpected end".into()),
        }
    }
}

/// Parses an expression and returns the state keys it names.
pub fn names(src: &str) -> Result<BTreeSet<String>, String> {
    let toks = lex(src)?;
    if toks.is_empty() {
        return Err("empty expression".into());
    }
    let mut p = Parser {
        toks,
        pos: 0,
        names: BTreeSet::new(),
    };
    p.ternary()?;
    if p.pos != p.toks.len() {
        return Err(format!("unexpected {:?}", p.toks[p.pos]));
    }
    Ok(p.names)
}

#[cfg(test)]
mod tests {
    use super::names;

    #[test]
    fn lists_state_keys() {
        let n = names("kitchen + porch > 0 ? round(total / 3, 1) : 0").unwrap();
        assert_eq!(
            n.into_iter().collect::<Vec<_>>(),
            ["kitchen", "porch", "total"]
        );
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            "",
            "a +",
            "(a",
            "foo(1)",
            "abs(1, 2)",
            "a b",
            "a $ b",
            "1..2",
            "a ? b",
        ] {
            assert!(names(bad).is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn literals_are_not_keys() {
        assert!(names("!true && 2.5 >= .5").unwrap().is_empty());
    }
}
