//! Guest forward branches of a mesh program, as selects.
//!
//! The emitter guards the instructions a branch may skip with
//! `if (tb_skip < N) { ... }`, so every register the block writes is merged
//! after it, and the merged values stay live across the group barriers that the
//! lane votes need. A driver was measured giving one wave of a 128-thread mesh
//! group the values of the edge it did not take. Here the block is gone: each
//! statement computes its value on every lane and the write selects it, so no
//! value of a skip is merged by control flow. What can touch memory, and what
//! is not a plain value, keeps a branch of its own.
use super::exec_group::{is_any_decl_head, is_pure_expr};
use std::collections::{HashMap, HashSet};

const INDENT: &str = "    ";

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn identifier(text: &str) -> bool {
    !text.is_empty() && !text.as_bytes()[0].is_ascii_digit() && text.bytes().all(is_ident)
}

fn numbered(token: &str, prefix: &str) -> bool {
    token.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// A register or flag of the function body, with its type.
fn register(token: &str) -> Option<&'static str> {
    if ["s", "v", "tb_s", "tb_dsel", "tb_flat_scratch"].iter().any(|prefix| numbered(token, prefix))
        || matches!(token, "exec_lo" | "exec_hi" | "vcc_lo" | "vcc_hi" | "scc" | "m0" | "nul" | "tb_skip" | "tb_fp_mode")
    {
        return Some("uint");
    }
    numbered(token, "tb_c").then_some("bool")
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| !w.is_empty())
}

/// Whether the division at `at` is of a float one, or by a literal.
fn divides(expr: &str, at: usize) -> bool {
    let divisor = expr[at + 1..].trim_start();
    expr[..at].trim_end().ends_with("1.0")
        || (divisor.starts_with(|c: char| c.is_ascii_digit()) && !divisor.starts_with('0'))
}

/// Whether the expression can run on a lane that skips it: no memory, no calls
/// with effects, and no integer division, whose divisor may then be zero.
fn pure(expr: &str, locals: &HashMap<&str, &str>) -> bool {
    if expr.contains('%') || expr.match_indices('/').any(|(at, _)| !divides(expr, at)) {
        return false;
    }
    // Values a group exchange returned, which are ordinary locals.
    let exchanged = [
        "page_vcc", "page_mask", "page_value", "mesh_scc", "mask_scc", "first_mask", "first_lane", "first_value", "other_row", "shifted", "exec_words",
    ];
    let mut plain = String::with_capacity(expr.len());
    let mut rest = expr;
    while let Some(start) = rest.find(|c: char| c.is_ascii_alphabetic() || c == '_') {
        let end = rest[start..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map_or(rest.len(), |n| start + n);
        let word = &rest[start..end];
        plain.push_str(&rest[..start]);
        plain.push_str(if locals.contains_key(word) || numbered(word, "tb_dsel") || exchanged.iter().any(|prefix| numbered(word, prefix)) || word == "tb_skip" { "s0" } else { word });
        rest = &rest[end..];
    }
    plain.push_str(rest);
    is_pure_expr(&plain)
}

/// The end of the bracket that opens at `at`, past it.
fn closing(text: &str, at: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, b) in text.bytes().enumerate().skip(at) {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn skip_space(text: &str, at: usize) -> usize {
    text[at..].find(|c: char| !c.is_whitespace()).map_or(text.len(), |n| at + n)
}

fn keyword(text: &str, at: usize, word: &str) -> bool {
    text[at..].starts_with(word) && !text.as_bytes().get(at + word.len()).copied().is_some_and(is_ident)
}

/// The end of the statement that starts at `at`, past it.
fn statement_end(text: &str, at: usize) -> Option<usize> {
    let at = skip_space(text, at);
    match text.as_bytes().get(at)? {
        b'{' => return closing(text, at),
        b'[' => return statement_end(text, closing(text, at)?),
        _ => {}
    }
    for word in ["if", "for", "while", "switch"] {
        if keyword(text, at, word) {
            let mut end = statement_end(text, closing(text, text[at..].find('(')? + at)?)?;
            let next = skip_space(text, end);
            if word == "if" && keyword(text, next, "else") {
                end = statement_end(text, next + 4)?;
            }
            return Some(end);
        }
    }
    let mut from = at;
    if keyword(text, at, "do") {
        from = statement_end(text, at + 2)?;
    }
    let bytes = text.as_bytes();
    while from < bytes.len() {
        match bytes[from] {
            b';' => return Some(from + 1),
            b'(' | b'[' | b'{' => from = closing(text, from)?,
            b')' | b']' | b'}' => return None,
            _ => from += 1,
        }
    }
    None
}

enum Piece<'a> {
    Comment(&'a str),
    Statement(&'a str),
}

fn pieces(block: &str) -> Option<Vec<Piece<'_>>> {
    if block.contains(['"', '#', '\\']) || block.contains("/*") {
        return None;
    }
    let mut found = Vec::new();
    let mut at = skip_space(block, 0);
    while at < block.len() {
        if block[at..].starts_with("//") {
            let end = block[at..].find('\n').map_or(block.len(), |n| at + n);
            found.push(Piece::Comment(&block[at..end]));
            at = skip_space(block, end);
            continue;
        }
        let end = statement_end(block, at)?;
        let statement = block[at..end].trim();
        // A comment inside a statement could hide a bracket.
        if statement.contains("//") {
            return None;
        }
        found.push(Piece::Statement(statement));
        at = skip_space(block, end);
    }
    Some(found)
}

/// `if (condition) { block }`, and what follows its `else`.
fn block_if(text: &str) -> Option<(&str, &str, Option<&str>)> {
    if !keyword(text, 0, "if") {
        return None;
    }
    let open = text.find('(')?;
    let close = closing(text, open)?;
    let then = text[close..].trim();
    let end = then.starts_with('{').then(|| closing(then, 0)).flatten()?;
    let rest = then[end..].trim();
    let rest = if rest.is_empty() { None } else { Some(rest.strip_prefix("else")?.trim()) };
    Some((text[open + 1..close - 1].trim(), &then[1..end - 1], rest))
}

/// Split at commas outside brackets.
fn commas(text: &str) -> Vec<&str> {
    let (mut depth, mut from, mut out) = (0usize, 0, Vec::new());
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                out.push(&text[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[from..]);
    out
}

/// `name = value` or `name op= value`, with the value as a whole.
fn assignment(text: &str) -> Option<(&str, String)> {
    let text = text.strip_suffix(';').unwrap_or(text).trim();
    let end = text.bytes().position(|b| !is_ident(b))?;
    let name = &text[..end];
    if !identifier(name) {
        return None;
    }
    let rest = text[end..].trim_start();
    if let Some(value) = rest.strip_prefix('=') {
        return (!value.starts_with('=')).then(|| (name, value.trim().to_owned()));
    }
    for op in ["<<", ">>", "+", "-", "*", "&", "|", "^"] {
        if let Some(value) = rest.strip_prefix(op).and_then(|v| v.strip_prefix('=')) {
            return Some((name, format!("({name} {op} ({}))", value.trim())));
        }
    }
    None
}

struct Declaration<'a> {
    ty: &'a str,
    items: Vec<(&'a str, Option<&'a str>)>,
}

/// A declaration of plain numbers, or (`Err`) of one resource handle.
fn declaration(text: &str) -> Option<Result<Declaration<'_>, &str>> {
    let text = text.strip_suffix(';')?.trim();
    let head = text.split(|c: char| c.is_whitespace() || c == '<').next()?;
    if is_any_decl_head(head) || matches!(head, "uint64_t" | "int64_t") {
        let mut items = Vec::new();
        for item in commas(text[head.len()..].trim_start()) {
            let (name, value) = match item.split_once('=') {
                Some((name, value)) => (name.trim(), Some(value.trim())),
                None => (item.trim(), None),
            };
            if !identifier(name) {
                return None;
            }
            items.push((name, value));
        }
        return Some(Ok(Declaration { ty: head, items }));
    }
    let handle = ["Buffer", "ByteAddressBuffer", "StructuredBuffer", "SamplerState", "SamplerComparisonState", "ConstantBuffer"];
    let handle = handle.contains(&head) || head.starts_with("Texture") || head.starts_with("RW");
    if !handle {
        return None;
    }
    let rest = text[head.len()..].trim_start();
    let rest = if rest.starts_with('<') { rest[rest.find('>')? + 1..].trim_start() } else { rest };
    let name = &rest[..rest.bytes().position(|b| !is_ident(b)).unwrap_or(rest.len())];
    identifier(name).then_some(Err(name))
}

/// `if (condition) statement`, with nothing after it.
fn single_if(text: &str) -> Option<(&str, &str)> {
    if !keyword(text, 0, "if") {
        return None;
    }
    let open = text.find('(')?;
    let close = closing(text, open)?;
    let then = text[close..].trim();
    (statement_end(then, 0) == Some(then.len()) && !then.starts_with(['{', '[']) && !keyword(then, 0, "if"))
        .then(|| (text[open + 1..close - 1].trim(), then))
}

struct Rewriter {
    out: String,
    /// A branch not written yet: its guard and its code. Reads next to each
    /// other share one.
    open: Option<(String, String)>,
    fresh: usize,
}

struct Scope<'a> {
    guard: String,
    types: HashMap<&'a str, &'a str>,
    /// Handles assigned in the block: each branch that uses one assigns it again.
    handles: Vec<(&'a str, &'a str)>,
}

impl Rewriter {
    fn line(&mut self, text: &str) {
        self.flush();
        self.declare(text);
    }

    /// A line that no open branch can depend on.
    fn declare(&mut self, text: &str) {
        self.out.push_str(INDENT);
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn branch(&mut self, scope: &Scope<'_>, guard: &str, statement: &str) {
        if self.open.as_ref().is_some_and(|(open, _)| open != guard) {
            self.flush();
        }
        let (_, code) = self.open.get_or_insert_with(|| (guard.to_owned(), String::new()));
        for &(name, bind) in &scope.handles {
            if words(statement).any(|word| word == name) && !code.contains(bind) {
                code.push_str(bind);
                code.push(' ');
            }
        }
        code.push_str(statement);
        code.push(' ');
    }

    fn flush(&mut self) {
        if let Some((guard, code)) = self.open.take() {
            self.declare(&format!("if ({guard}) {{ {code}}}"));
        }
    }

    fn write(&mut self, scope: &Scope<'_>, guard: &str, ty: &str, name: &str, value: &str) {
        if pure(value, &scope.types) {
            self.line(&format!("{name} = select({guard}, {ty}({value}), {name});"));
            return;
        }
        let read = format!("tb_r{}", self.fresh);
        self.fresh += 1;
        self.declare(&format!("{ty} {read} = ({ty})0;"));
        self.branch(scope, guard, &format!("{read} = {value};"));
        self.line(&format!("{name} = select({guard}, {read}, {name});"));
    }

    fn statement<'a>(&mut self, scope: &mut Scope<'a>, text: &'a str) {
        match declaration(text) {
            Some(Ok(Declaration { ty, items })) => {
                for (name, value) in items {
                    scope.types.insert(name, ty);
                    match value {
                        Some(value) if pure(value, &scope.types) => self.line(&format!("{ty} {name} = {value};")),
                        Some(value) => {
                            self.declare(&format!("{ty} {name} = ({ty})0;"));
                            let guard = scope.guard.clone();
                            self.branch(scope, &guard, &format!("{name} = {value};"));
                        }
                        None => self.declare(&format!("{ty} {name} = ({ty})0;")),
                    }
                }
                return;
            }
            Some(Err(name)) => {
                scope.handles.push((name, text));
                return;
            }
            None => {}
        }
        let guard = scope.guard.clone();
        if let Some((name, value)) = assignment(text) {
            if value.starts_with("ResourceDescriptorHeap[") || value.starts_with("SamplerDescriptorHeap[") {
                scope.handles.retain(|&(bound, _)| bound != name);
                scope.handles.push((name, text));
                return;
            }
            if let Some(ty) = register(name).or_else(|| scope.types.get(name).copied()) {
                return self.write(scope, &guard, ty, name, &value);
            }
        }
        if let Some((condition, then)) = single_if(text) {
            if let Some((name, value)) = assignment(then).filter(|_| pure(condition, &scope.types)) {
                let ty = register(name).or_else(|| scope.types.get(name).copied());
                if let Some(ty) = ty.filter(|_| register(name).is_some() || pure(&value, &scope.types)) {
                    let both = format!("tb_w{}", self.fresh);
                    self.fresh += 1;
                    self.line(&format!("bool {both} = and({guard}, bool({condition}));"));
                    return self.write(scope, &both, ty, name, &value);
                }
            }
        }
        if let Some((condition, block, rest)) = block_if(text) {
            if let Some(found) = pieces(block).filter(|_| pure(condition, &scope.types)) {
                let inner = format!("tb_w{}", self.fresh);
                self.fresh += 1;
                self.line(&format!("bool {inner} = and({guard}, bool({condition}));"));
                let other = rest.map(|rest| {
                    let other = format!("tb_w{}", self.fresh);
                    self.fresh += 1;
                    self.line(&format!("bool {other} = and({guard}, !{inner});"));
                    (other, rest)
                });
                scope.guard = inner;
                self.pieces(scope, &found);
                if let Some((other, rest)) = other {
                    scope.guard = other;
                    match rest.strip_prefix('{').and_then(|block| block.strip_suffix('}')).and_then(pieces) {
                        Some(found) => self.pieces(scope, &found),
                        None => self.statement(scope, rest),
                    }
                    self.flush();
                }
                scope.guard = guard;
                return;
            }
        }
        self.branch(scope, &guard, text);
    }

    fn pieces<'a>(&mut self, scope: &mut Scope<'a>, found: &[Piece<'a>]) {
        for piece in found {
            match piece {
                Piece::Comment(text) => self.declare(text),
                Piece::Statement(text) => self.statement(scope, text),
            }
        }
        // No branch crosses the end of its block.
        self.flush();
    }
}

/// Whether a statement declares something this pass does not know how to take
/// out of its block, so that the block must stay.
fn foreign(pieces: &[Piece<'_>]) -> bool {
    pieces.iter().any(|piece| {
        let Piece::Statement(text) = piece else { return false };
        if declaration(text).is_some() {
            return false;
        }
        if let Some((_, block, rest)) = block_if(text) {
            return [Some(block), rest].into_iter().flatten().any(|arm| {
                let arm = arm.strip_prefix('{').and_then(|arm| arm.strip_suffix('}')).unwrap_or(arm);
                self::pieces(arm).is_none_or(|found| foreign(&found))
            });
        }
        // `type name` or `type<...> name`, which no other statement starts with.
        let word = words(text).next().unwrap_or_default();
        let mut rest = text.strip_prefix(word).unwrap_or_default();
        if let Some(open) = rest.strip_prefix('<') {
            rest = open.find('>').map_or("", |end| &open[end + 1..]);
        }
        let next = rest.trim_start();
        !matches!(word, "" | "if" | "for" | "while" | "do" | "switch" | "return" | "else" | "break" | "continue" | "discard")
            && rest.len() != next.len()
            && next.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
    })
}

/// Names that leave the blocks they are declared in.
fn declared<'a>(pieces: &[Piece<'a>]) -> Vec<&'a str> {
    let mut names = Vec::new();
    for piece in pieces {
        if let Piece::Statement(text) = piece {
            declares(text, &mut names);
        }
    }
    names
}

fn declares<'a>(text: &'a str, names: &mut Vec<&'a str>) {
    if let Some(Ok(found)) = declaration(text) {
        names.extend(found.items.iter().map(|&(name, _)| name));
    } else if let Some((_, block, rest)) = block_if(text) {
        for arm in [Some(block), rest].into_iter().flatten() {
            let arm = arm.strip_prefix('{').and_then(|arm| arm.strip_suffix('}')).unwrap_or(arm);
            names.extend(pieces(arm).map(|found| declared(&found)).unwrap_or_default());
        }
    }
}

fn skip_target(line: &str) -> Option<&str> {
    let target = line.strip_prefix("    if (tb_skip < ")?.strip_suffix("u) {")?;
    target.bytes().all(|b| b.is_ascii_digit()).then_some(target)
}

/// Rewrite every guarded block of a function body.
pub(super) fn select(body: &str) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let mut rewriter = Rewriter { out: String::with_capacity(body.len() * 2), open: None, fresh: 0 };
    let mut guards = 0usize;
    // The locals of a block leave it, so a name must be declared once.
    let mut seen: HashSet<String> = HashSet::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for word in lines.iter().flat_map(|line| words(line)) {
        if register(word).is_none() {
            *counts.entry(word).or_default() += 1;
        }
    }
    let mut at = 0;
    while at < lines.len() {
        let Some(target) = skip_target(lines[at]) else {
            match taken(lines[at]) {
                Some(line) => rewriter.line(&line),
                None => {
                    rewriter.out.push_str(lines[at]);
                    rewriter.out.push('\n');
                }
            }
            at += 1;
            continue;
        };
        let mut depth = 1;
        let end = (at + 1..lines.len()).find(|&i| {
            let code = lines[i].split("//").next().unwrap_or_default();
            for b in code.bytes() {
                match b {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => {}
                }
            }
            depth == 0
        });
        let end = end.unwrap_or(lines.len() - 1);
        let block = lines[at + 1..end].join("\n");
        let found = pieces(&block).filter(|found| !foreign(found)).filter(|found| {
            let mut own = HashMap::new();
            for piece in found {
                if let Piece::Statement(text) = piece {
                    for word in words(text) {
                        *own.entry(word).or_insert(0usize) += 1;
                    }
                }
            }
            // Comments name no local, so a local's uses are all in this block.
            declared(found).iter().all(|name| {
                let elsewhere = counts.get(name).copied().unwrap_or(0) > own[name];
                let twice = declared(found).iter().filter(|other| *other == name).count() > 1;
                !elsewhere && !twice && !seen.contains(*name)
            })
        });
        let Some(found) = found else {
            for line in &lines[at..=end] {
                rewriter.out.push_str(line);
                rewriter.out.push('\n');
            }
            at = end + 1;
            continue;
        };
        seen.extend(declared(&found).into_iter().map(str::to_owned));
        let guard = format!("tb_g{guards}");
        guards += 1;
        rewriter.line(&format!("bool {guard} = tb_skip < {target}u;"));
        let mut scope = Scope { guard, types: HashMap::new(), handles: Vec::new() };
        rewriter.pieces(&mut scope, &found);
        at = end + 1;
    }
    rewriter.out
}

/// A taken branch outside any block, without the branch.
fn taken(line: &str) -> Option<String> {
    let text = line.strip_prefix(INDENT)?;
    let (condition, then) = single_if(text)?;
    let (name, value) = assignment(then)?;
    (name == "tb_skip" && pure(condition, &HashMap::new()) && pure(&value, &HashMap::new()))
        .then(|| format!("tb_skip = select(bool({condition}), {value}, tb_skip);"))
}

#[cfg(test)]
#[path = "../tests/hlsl/mesh_skips.rs"]
mod tests;
