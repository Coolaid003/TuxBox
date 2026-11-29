//! Replace guarded pure VGPR write blocks and lines with HLSL `select()`.

use std::fmt::Write;

use super::{is_pure_expr, is_sdwa_temp, is_vgpr_name, parse_guarded, parse_temp_decl, speculable, LineKind};

enum InnerItem<'a> {
    Comment(&'a str),
    TempDecl(&'a str),
    Write { dest: &'a str, expr: &'a str },
}

fn parse_unwrapped_write(line: &str) -> Option<(&str, &str)> {
    let stmt = line.trim_start_matches(' ');
    let (dest, expr) = stmt.strip_suffix(';')?.split_once(" = ")?;
    ((is_vgpr_name(dest) || is_sdwa_temp(dest)) && is_pure_expr(expr) && speculable(expr))
        .then_some((dest, expr))
}

/// Turn guarded groups and lines of pure VGPR writes into non-branching `select()`s:
/// `if (exec_lo & 1u) { v = e; ... }` becomes `{ bool tb_p = ...; v = select(tb_p, (uint)(e), v); ... }`.
///
/// Every write in a grouped region observes the same EXEC bit, so evaluating pure ALU
/// expressions in every lane and keeping the prior value when inactive preserves program
/// semantics while removing branch diamonds that dominate DXC and `dxil-spirv` CFG passes.
/// Integer `/` and `%` stay guarded so inactive lanes never trigger zero-divisor UB.
pub(in crate::hlsl) fn predicate(body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = body.lines().collect();
    let trailing_newline = body.ends_with('\n');
    let mut out = String::with_capacity(body.len() + body.len() / 4);
    let mut i = 0;

    let push_line = |buf: &mut String, text: &str, more: bool| {
        buf.push_str(text);
        if more || trailing_newline {
            buf.push('\n');
        }
    };

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start_matches(' ');
        let indent = &line[..line.len() - trimmed.len()];
        let guard = ["exec_lo & 1u", "exec_lo & tb_lane_bit"]
            .into_iter()
            .find(|g| trimmed == format!("if ({g}) {{"));

        if let Some(g) = guard {
            let close = format!("{indent}}}");
            let mut items = Vec::new();
            let mut has_temp_decl = false;
            let mut write_count = 0usize;
            let mut j = i + 1;
            let mut ok = true;

            while j < lines.len() && lines[j] != close {
                let inner = lines[j];
                if inner.trim_start().starts_with("//") {
                    items.push(InnerItem::Comment(inner));
                } else if let Some(LineKind::TempDecl { decls, .. }) = parse_temp_decl(inner) {
                    if decls.iter().all(|(_, rhs)| speculable(rhs)) {
                        has_temp_decl = true;
                        items.push(InnerItem::TempDecl(inner));
                    } else {
                        ok = false;
                        break;
                    }
                } else if let Some((dest, expr)) = parse_unwrapped_write(inner) {
                    write_count += 1;
                    items.push(InnerItem::Write { dest, expr });
                } else {
                    ok = false;
                    break;
                }
                j += 1;
            }

            if ok && j < lines.len() && write_count > 0 {
                let has_more = j + 1 < lines.len();
                if !has_temp_decl && write_count == 1 {
                    for (idx, item) in items.iter().enumerate() {
                        let more = has_more || idx + 1 < items.len();
                        match item {
                            InnerItem::Comment(c) => push_line(&mut out, c, more),
                            InnerItem::Write { dest, expr } => {
                                write!(out, "{indent}{dest} = select(({g}) != 0u, (uint)({expr}), {dest});").unwrap();
                                if more || trailing_newline {
                                    out.push('\n');
                                }
                            }
                            InnerItem::TempDecl(_) => unreachable!(),
                        }
                    }
                } else {
                    writeln!(out, "{indent}{{ bool tb_p = ({g}) != 0u;").unwrap();
                    for item in &items {
                        match item {
                            InnerItem::Comment(c) | InnerItem::TempDecl(c) => writeln!(out, "{c}").unwrap(),
                            InnerItem::Write { dest, expr } => {
                                writeln!(out, "{indent}    {dest} = select(tb_p, (uint)({expr}), {dest});").unwrap();
                            }
                        }
                    }
                    push_line(&mut out, &close, has_more);
                }
                i = j + 1;
                continue;
            }
        } else if let Some(LineKind::Guarded { indent, guard, stmt, expr }) = parse_guarded(line) {
            if speculable(expr) {
                if let Some((dest, _)) = stmt.split_once(" = ") {
                    write!(
                        out,
                        "{indent}{dest} = select(({}) != 0u, (uint)({expr}), {dest});",
                        guard.expr()
                    )
                    .unwrap();
                    if i + 1 < lines.len() || trailing_newline {
                        out.push('\n');
                    }
                    i += 1;
                    continue;
                }
            }
        }

        push_line(&mut out, line, i + 1 < lines.len());
        i += 1;
    }

    out
}
