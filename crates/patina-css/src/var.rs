//! Custom properties and `var()` substitution (CSS Variables 1).
//!
//! - Values are flat item lists (see [`crate::syntax`]); substitution rebuilds the tree with
//!   an explicit stack of input frames, so nested fallbacks never recurse.
//! - Cycles among an element's custom properties are found with an iterative Tarjan SCC
//!   pass; every property on a cycle is invalid (guaranteed-invalid).
//! - Substitution depth is capped by `CssLimits::max_var_depth` and the result size by
//!   `CssLimits::max_var_result_bytes`; exceeding either makes the value invalid.

use std::collections::HashMap;
use std::sync::Arc;

use crate::stylesheet::CssLimits;
use crate::syntax::{BlockKind, Item, Token};

/// Computed custom properties of an element (values already substituted).
#[derive(Debug, Default, Clone)]
pub(crate) struct CustomEnv {
    map: HashMap<Box<str>, Arc<[Item]>>,
}

impl CustomEnv {
    pub fn get(&self, name: &str) -> Option<&Arc<[Item]>> {
        self.map.get(name)
    }
}

/// How an element declares one custom property (after the cascade).
pub(crate) enum CustomDecl<'a> {
    Tokens(&'a [Item]),
    Inherit,
    Initial,
}

/// Approximate source size of an item, for the result-size limit.
fn item_bytes(it: &Item) -> usize {
    1 + match it {
        Item::Token(Token::Ident(s))
        | Item::Token(Token::Function(s))
        | Item::Token(Token::AtKeyword(s))
        | Item::Token(Token::Hash(s, _))
        | Item::Token(Token::String(s))
        | Item::Token(Token::Url(s))
        | Item::Token(Token::Dimension(_, s)) => s.len(),
        Item::Block {
            kind: BlockKind::Function(s),
            ..
        } => s.len() + 1,
        _ => 0,
    }
}

fn is_var(it: &Item) -> bool {
    matches!(it, Item::Block { kind: BlockKind::Function(n), .. } if n.eq_ignore_ascii_case("var"))
}

/// Parse the arguments of the `var(` block at `i`: the name and the fallback range.
fn var_args(items: &[Item], i: usize) -> Option<(&str, Option<(usize, usize)>)> {
    let Item::Block { end, .. } = items.get(i)? else {
        return None;
    };
    let end = (*end as usize).min(items.len());
    let mut k = i + 1;
    while k < end && items[k].is_ws() {
        k += 1;
    }
    let name = match items.get(k) {
        Some(Item::Token(Token::Ident(n))) if n.starts_with("--") && k < end => n.as_ref(),
        _ => return None,
    };
    k += 1;
    while k < end && items[k].is_ws() {
        k += 1;
    }
    if k >= end {
        return Some((name, None));
    }
    match items.get(k) {
        // The fallback is used with leading and trailing whitespace removed.
        Some(Item::Token(Token::Comma)) => {
            Some((name, Some(crate::props::trim(items, k + 1, end))))
        }
        _ => None,
    }
}

/// Names referenced by `var()` anywhere in `items` (fallbacks included).
fn references(items: &[Item]) -> Vec<&str> {
    let mut out = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if is_var(it) {
            if let Some((n, _)) = var_args(items, i) {
                out.push(n);
            }
        }
    }
    out
}

/// Substitute every `var()` in `src` using `env`. `None` when a reference is invalid
/// without a fallback, the syntax of a `var()` is wrong, or a limit is hit.
pub(crate) fn substitute(src: &[Item], env: &CustomEnv, limits: &CssLimits) -> Option<Vec<Item>> {
    struct Frame<'a> {
        items: &'a [Item],
        pos: usize,
        end: usize,
    }
    let mut out: Vec<Item> = Vec::new();
    let mut bytes = 0usize;
    let mut frames: Vec<Frame<'_>> = vec![Frame {
        items: src,
        pos: 0,
        end: src.len(),
    }];
    // Open output blocks: (index in `out`, frame index, input end).
    let mut open: Vec<(usize, usize, usize)> = Vec::new();
    while let Some(fi) = frames.len().checked_sub(1) {
        while let Some(&(oi, ofi, oend)) = open.last() {
            if ofi == fi && frames[fi].pos >= oend {
                let len = out.len() as u32;
                if let Some(Item::Block { end, .. }) = out.get_mut(oi) {
                    *end = len;
                }
                open.pop();
            } else {
                break;
            }
        }
        let (items, i, fend) = {
            let f = &frames[fi];
            (f.items, f.pos, f.end)
        };
        if i >= fend {
            // Close blocks left open by this frame (malformed input) and pop it.
            while let Some(&(oi, ofi, _)) = open.last() {
                if ofi != fi {
                    break;
                }
                let len = out.len() as u32;
                if let Some(Item::Block { end, .. }) = out.get_mut(oi) {
                    *end = len;
                }
                open.pop();
            }
            frames.pop();
            continue;
        }
        let it = items.get(i)?;
        match it {
            Item::Block { end, .. } if is_var(it) => {
                let bend = (*end as usize).clamp(i + 1, fend);
                frames[fi].pos = bend;
                let (name, fallback) = var_args(items, i)?;
                if let Some(v) = env.get(name) {
                    let base = out.len();
                    for x in v.iter() {
                        bytes += item_bytes(x);
                        out.push(match x {
                            Item::Block { kind, end } => Item::Block {
                                kind: kind.clone(),
                                end: (*end as usize + base) as u32,
                            },
                            t => t.clone(),
                        });
                    }
                } else if let Some((fs, fe)) = fallback {
                    if frames.len() as u32 > limits.max_var_depth {
                        return None;
                    }
                    frames.push(Frame {
                        items,
                        pos: fs,
                        end: fe.min(bend),
                    });
                } else {
                    return None;
                }
            }
            Item::Block { kind, end } => {
                out.push(Item::Block {
                    kind: kind.clone(),
                    end: 0,
                });
                bytes += item_bytes(it);
                open.push((out.len() - 1, fi, (*end as usize).clamp(i + 1, fend)));
                frames[fi].pos = i + 1;
            }
            Item::Token(t) => {
                bytes += item_bytes(it);
                out.push(Item::Token(t.clone()));
                frames[fi].pos = i + 1;
            }
        }
        if bytes > limits.max_var_result_bytes {
            return None;
        }
    }
    let len = out.len() as u32;
    for (oi, _, _) in open {
        if let Some(Item::Block { end, .. }) = out.get_mut(oi) {
            *end = len;
        }
    }
    Some(out)
}

/// Trim whitespace items at both ends of a standalone list.
fn trimmed(mut v: Vec<Item>) -> Vec<Item> {
    while v.last().is_some_and(Item::is_ws) {
        // A trailing whitespace token is never inside a block that is still open at the end
        // unless the block runs to the end; blocks ending at `len` keep their end valid
        // after the pop because `end` is clamped by readers.
        v.pop();
    }
    let lead = v.iter().take_while(|it| it.is_ws()).count();
    if lead > 0 {
        v.drain(..lead);
        for it in &mut v {
            if let Item::Block { end, .. } = it {
                *end = end.saturating_sub(lead as u32);
            }
        }
    }
    let len = v.len() as u32;
    for it in &mut v {
        if let Item::Block { end, .. } = it {
            *end = (*end).min(len);
        }
    }
    v
}

/// Compute an element's custom properties from its parent's and its declarations.
pub(crate) fn compute_env(
    parent: &Arc<CustomEnv>,
    declared: &[(&str, CustomDecl<'_>)],
    limits: &CssLimits,
) -> Arc<CustomEnv> {
    let mut env: CustomEnv = (**parent).clone();
    // Raw values to resolve, by name.
    let mut names: Vec<&str> = Vec::new();
    let mut raw: Vec<&[Item]> = Vec::new();
    let mut ix: HashMap<&str, usize> = HashMap::new();
    for (name, d) in declared {
        match d {
            CustomDecl::Inherit => {}
            CustomDecl::Initial => {
                env.map.remove(*name);
            }
            CustomDecl::Tokens(t) => {
                if references(t).is_empty() {
                    env.map
                        .insert((*name).into(), Arc::from(trimmed(t.to_vec())));
                } else {
                    ix.insert(name, names.len());
                    names.push(name);
                    raw.push(t);
                }
            }
        }
    }
    if names.is_empty() {
        return Arc::new(env);
    }
    // The values being resolved must not see the parent's values of the same names.
    for n in &names {
        env.map.remove(*n);
    }
    let edges: Vec<Vec<usize>> = raw
        .iter()
        .map(|t| {
            references(t)
                .into_iter()
                .filter_map(|r| ix.get(r).copied())
                .collect()
        })
        .collect();
    // Iterative Tarjan: SCCs come out dependencies-first.
    let n = names.len();
    let mut index = vec![u32::MAX; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut counter = 0u32;
    let mut order: Vec<(usize, bool)> = Vec::new(); // (node, cyclic)
    for root in 0..n {
        if index[root] != u32::MAX {
            continue;
        }
        let mut call: Vec<(usize, usize)> = vec![(root, 0)];
        index[root] = counter;
        low[root] = counter;
        counter += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&mut (v, ref mut ei)) = call.last_mut() {
            if let Some(&w) = edges[v].get(*ei) {
                *ei += 1;
                if index[w] == u32::MAX {
                    index[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    call.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            call.pop();
            if let Some(&(p, _)) = call.last() {
                low[p] = low[p].min(low[v]);
            }
            if low[v] == index[v] {
                let mut comp = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                let cyclic = comp.len() > 1 || edges[v].contains(&v);
                for w in comp {
                    order.push((w, cyclic));
                }
            }
        }
    }
    for (v, cyclic) in order {
        if cyclic {
            continue;
        }
        if let Some(out) = substitute(raw[v], &env, limits) {
            env.map.insert(names[v].into(), Arc::from(trimmed(out)));
        }
    }
    Arc::new(env)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize_items;

    fn items(s: &str) -> Vec<Item> {
        tokenize_items(s, 100_000, 10).0
    }

    fn text(v: &[Item]) -> String {
        v.iter()
            .map(|it| match it {
                Item::Token(Token::Ident(s)) => s.to_string(),
                Item::Token(Token::Whitespace) => " ".into(),
                Item::Token(Token::Comma) => ",".into(),
                Item::Token(Token::Dimension(n, u)) => format!("{}{u}", n.value),
                Item::Block { .. } => "(".into(),
                _ => "?".into(),
            })
            .collect()
    }

    #[test]
    fn fallback_and_cycles() {
        let l = CssLimits::default();
        let a = items("1px");
        let b = items("var(--a) var(--zz, 2px)");
        let c1 = items("var(--d)");
        let d1 = items("var(--c)");
        let parent = Arc::new(CustomEnv::default());
        let env = compute_env(
            &parent,
            &[
                ("--a", CustomDecl::Tokens(&a)),
                ("--b", CustomDecl::Tokens(&b)),
                ("--c", CustomDecl::Tokens(&c1)),
                ("--d", CustomDecl::Tokens(&d1)),
            ],
            &l,
        );
        assert_eq!(text(env.get("--b").unwrap()), "1px 2px");
        assert!(env.get("--c").is_none());
        assert!(env.get("--d").is_none());
        let w = items("var(--c, 5px)");
        assert!(substitute(&w, &env, &l).is_some());
        let w = items("var(--c)");
        assert!(substitute(&w, &env, &l).is_none());
    }

    #[test]
    fn deep_fallbacks_hit_the_limit() {
        let l = CssLimits::default();
        let mut s = String::new();
        for _ in 0..10_000 {
            s.push_str("var(--x, ");
        }
        s.push_str("1px");
        let v = items(&s);
        assert!(substitute(&v, &CustomEnv::default(), &l).is_none());
    }

    #[test]
    fn exponential_growth_is_capped() {
        let l = CssLimits::default();
        let mut decls_src = vec![items("x x")];
        for i in 1..40 {
            decls_src.push(items(&format!("var(--v{}) var(--v{})", i - 1, i - 1)));
        }
        let names: Vec<String> = (0..40).map(|i| format!("--v{i}")).collect();
        let declared: Vec<(&str, CustomDecl<'_>)> = names
            .iter()
            .zip(&decls_src)
            .map(|(n, t)| (n.as_str(), CustomDecl::Tokens(t)))
            .collect();
        let env = compute_env(&Arc::new(CustomEnv::default()), &declared, &l);
        assert!(env.get("--v39").is_none());
        assert!(env.get("--v5").is_some());
    }
}
