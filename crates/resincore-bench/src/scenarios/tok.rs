//! `tok.mb_s`, `tok.allocs`, `tok.tokens`: the tokenizer over the 1 MiB corpus with a sink
//! that only counts (design §6.3, §12.2).
//!
//! The corpus is fed as one chunk and the sink never switches the tokenizer state (no tree
//! builder), so `<script>`/`<style>` contents are tokenized as markup. A fresh
//! [`Tokenizer`] per run makes `tok.allocs` include its buffer growth.

use resincore_html::ParseError;
use resincore_html::tokenizer::{SinkResult, SourcePos, Token, TokenSink, Tokenizer};

use crate::harness::Ctx;

/// Counts tokens and parse errors.
#[derive(Default)]
struct Counter {
    tokens: u64,
    errors: u64,
}

impl TokenSink for Counter {
    fn token(&mut self, token: Token<'_>, _pos: SourcePos) -> SinkResult {
        std::hint::black_box(&token);
        self.tokens += 1;
        SinkResult::Continue
    }

    fn parse_error(&mut self, _error: ParseError, _pos: SourcePos) {
        self.errors += 1;
    }
}

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let corpus = ctx.data().corpus()?;
    let text = std::str::from_utf8(corpus).map_err(|_| "corpus is not UTF-8")?;
    let m = ctx.measure(|| {
        let mut tokenizer = Tokenizer::new();
        let mut sink = Counter::default();
        tokenizer.feed(text, &mut sink);
        tokenizer.finish(&mut sink);
        Ok((sink.tokens, sink.errors))
    })?;
    ctx.throughput("tok.mb_s", corpus.len() as u64, &m);
    ctx.alloc_metrics("tok", &m);
    ctx.det("tok.tokens", "count", m.output.0 as f64, m.output_stable);
    ctx.det(
        "tok.parse_errors",
        "count",
        m.output.1 as f64,
        m.output_stable,
    );
    Ok(())
}
