//! `dom.node_size` and `dom.naive.*`: DOM storage cost without the tree builder.
//!
//! Until the tree builder (WP-E) is merged, each static-10 page is turned into a DOM by a
//! deliberately naive builder driven straight by the tokenizer: one element per start tag,
//! a stack of open elements, end tags pop to the matching open element, adjacent character
//! tokens merge into one Text node. No implied elements, no foster parenting, no adoption
//! agency. Node, attribute and text counts are close to what the real parser produces, so
//! `dom.naive.bytes_per_node.*` (= `MemoryUsage::structural() / node_count` after
//! `compact()`, design §12.2) tracks the cost of `patina-dom`'s storage. The official
//! `dom.bytes_per_node.mean` needs `parse_bytes` and is reported unavailable until then.

use patina_common::Atom;
use patina_dom::{Document, DomError, Namespace, Node, NodeId};
use patina_html::tokenizer::{SinkResult, SourcePos, State, Token, TokenSink, Tokenizer};

use super::static10;
use crate::harness::{Ctx, round};

/// Open elements kept on the naive stack (deeper start tags become leaves).
const MAX_DEPTH: usize = 512;

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    ctx.det(
        "dom.node_size",
        "bytes",
        std::mem::size_of::<Node>() as f64,
        true,
    );
    ctx.unavailable(
        "dom.bytes_per_node.mean",
        "needs the tree builder (WP-E); dom.naive.bytes_per_node.* is the stand-in",
    );

    let pages = static10::pages(ctx.data())?;
    let alloc = ctx.alloc();
    let mut ratios = Vec::with_capacity(pages.len());
    let (mut nodes, mut text_bytes, mut total, mut heap) = (0u64, 0u64, 0u64, 0u64);
    let mut stable = true;
    for page in &pages {
        let text = page.decode()?;
        let m = ctx.measure(|| {
            let live_before = alloc.map(|a| a.snapshot().live_bytes);
            let doc = build(&text).map_err(|e| format!("{}: {e}", page.file))?;
            let heap = match (alloc, live_before) {
                (Some(a), Some(before)) => a.snapshot().live_bytes.saturating_sub(before),
                _ => 0,
            };
            let usage = doc.memory_usage();
            Ok((
                u64::from(doc.node_count()),
                usage.structural() as u64,
                usage.text_bytes as u64,
                usage.total() as u64,
                heap,
            ))
        })?;
        let (n, structural, text_len, page_total, page_heap) = m.output;
        stable &= m.output_stable;
        let ratio = if n > 0 {
            structural as f64 / n as f64
        } else {
            0.0
        };
        ratios.push(ratio);
        ctx.det(
            &format!("dom.naive.bytes_per_node.{}", page.stem()),
            "bytes/node",
            round(ratio, 3),
            m.output_stable,
        );
        nodes += n;
        text_bytes += text_len;
        total += page_total;
        heap += page_heap;
    }
    let mean = ratios.iter().sum::<f64>() / ratios.len().max(1) as f64;
    ctx.det(
        "dom.naive.bytes_per_node.mean",
        "bytes/node",
        round(mean, 3),
        stable,
    );
    ctx.det("dom.naive.nodes", "count", nodes as f64, stable);
    ctx.det("dom.naive.text_bytes", "bytes", text_bytes as f64, stable);
    if alloc.is_some() && heap > 0 {
        // How much of the documents' real heap `memory_usage()` accounts for (D: ±5%).
        ctx.det(
            "dom.naive.memory_usage_vs_heap_pct",
            "%",
            round(total as f64 * 100.0 / heap as f64, 2),
            stable,
        );
    }
    Ok(())
}

/// Build and compact the naive DOM of `html`.
fn build(html: &str) -> Result<Document, DomError> {
    let mut doc = Document::new();
    let root = doc.root();
    let mut sink = Naive {
        doc: &mut doc,
        stack: vec![(root, None)],
        last_text: None,
        error: None,
    };
    let mut tokenizer = Tokenizer::new();
    tokenizer.feed(html, &mut sink);
    tokenizer.finish(&mut sink);
    let error = sink.error.take();
    drop(sink);
    drop(tokenizer);
    if let Some(e) = error {
        return Err(e);
    }
    doc.compact();
    Ok(doc)
}

struct Naive<'d> {
    doc: &'d mut Document,
    /// Open elements: the document node (no name) then elements with their local name.
    stack: Vec<(NodeId, Option<Atom>)>,
    /// The Text node that character tokens extend, if the last node added was one.
    last_text: Option<NodeId>,
    error: Option<DomError>,
}

impl Naive<'_> {
    fn parent(&self) -> NodeId {
        self.stack
            .last()
            .map(|&(id, _)| id)
            .unwrap_or_else(|| self.doc.root())
    }

    fn step(&mut self, token: Token<'_>) -> Result<SinkResult, DomError> {
        match token {
            Token::StartTag(tag) => {
                self.last_text = None;
                let name = self.doc.intern(tag.name)?;
                let el = self.doc.create_element(Namespace::Html, name)?;
                for attr in tag.attrs() {
                    let attr_name = self.doc.intern(attr.name)?;
                    self.doc
                        .set_attribute(el, Namespace::None, attr_name, attr.value)?;
                }
                self.doc.append_child(self.parent(), el)?;
                if tag.self_closing || is_void(tag.name) || self.stack.len() >= MAX_DEPTH {
                    return Ok(SinkResult::Continue);
                }
                self.stack.push((el, Some(name)));
                Ok(match tag.name {
                    "script" => SinkResult::SwitchTo(State::ScriptData),
                    "style" | "xmp" | "iframe" | "noembed" | "noframes" => {
                        SinkResult::SwitchTo(State::Rawtext)
                    }
                    "title" | "textarea" => SinkResult::SwitchTo(State::Rcdata),
                    "plaintext" => SinkResult::SwitchTo(State::Plaintext),
                    _ => SinkResult::Continue,
                })
            }
            Token::EndTag(tag) => {
                self.last_text = None;
                let name =
                    Atom::from_static_str(tag.name).or_else(|| self.doc.atoms().get(tag.name));
                if let Some(name) = name {
                    // Never pop the document node at index 0.
                    if let Some(i) = self.stack.iter().rposition(|&(_, n)| n == Some(name)) {
                        self.stack.truncate(i.max(1));
                    }
                }
                Ok(SinkResult::Continue)
            }
            Token::Characters(s) => {
                match self.last_text {
                    Some(t) => self.doc.append_text(t, s)?,
                    None => {
                        let t = self.doc.create_text(s)?;
                        self.doc.append_child(self.parent(), t)?;
                        self.last_text = Some(t);
                    }
                }
                Ok(SinkResult::Continue)
            }
            Token::Comment(s) => {
                self.last_text = None;
                let c = self.doc.create_comment(s)?;
                self.doc.append_child(self.parent(), c)?;
                Ok(SinkResult::Continue)
            }
            Token::Doctype(d) => {
                self.last_text = None;
                let dt = self.doc.create_doctype(
                    d.name.unwrap_or(""),
                    d.public_id.unwrap_or(""),
                    d.system_id.unwrap_or(""),
                )?;
                let root = self.doc.root();
                self.doc.append_child(root, dt)?;
                Ok(SinkResult::Continue)
            }
            Token::ProcessingInstruction { .. } | Token::NullCharacter | Token::Eof => {
                Ok(SinkResult::Continue)
            }
        }
    }
}

impl TokenSink for Naive<'_> {
    fn token(&mut self, token: Token<'_>, _pos: SourcePos) -> SinkResult {
        if self.error.is_some() {
            return SinkResult::Continue;
        }
        match self.step(token) {
            Ok(result) => result,
            Err(e) => {
                self.error = Some(e);
                SinkResult::Continue
            }
        }
    }
}

/// Void elements of the HTML Standard (no end tag, never on the stack).
fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[cfg(test)]
mod tests {
    use super::build;

    #[test]
    fn naive_shape() {
        let doc = build("<!DOCTYPE html><p class=a>x<b>y</b>z<br>w</p><!--c-->").expect("build");
        // document, doctype, p, "x", b, "y", "z", br, "w", comment
        assert_eq!(doc.node_count(), 10);
        let mut out = String::new();
        patina_dom::debug::write_html5lib_tree(&doc, doc.root(), &mut out).expect("write");
        assert!(out.contains("<p>"), "{out}");
        assert!(out.contains("class=\"a\""), "{out}");
    }

    #[test]
    fn deep_and_broken_input_does_not_fail() {
        let deep = "<div>".repeat(5000) + &"</span>".repeat(10) + "<script>a<b</script>";
        let doc = build(&deep).expect("build");
        assert!(doc.node_count() > 5000);
    }
}
