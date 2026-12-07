//! The tree walk and block layout of [`crate::render_text`].
//!
//! The document is walked in tree order with sibling and parent links; every element that is
//! descended into gets one [`Frame`] on an explicit stack (bounded by
//! [`TextOptions::max_depth`]) that says what to undo when it is left. Block structure is kept
//! as a stack of [`Margin`]s (indent, `> `, list markers) that prefix every written line;
//! inline content goes through an [`Inline`] line builder.

use std::io::{self, Write};

use resincore_common::atoms;
use resincore_dom::{Document, NodeKind, NodeRef};
use resincore_url::Url;

use crate::inline::Inline;
use crate::links::{self, Links};
use crate::roles::{self, ListKind, Role, collapse, is_ascii_ws};
use crate::table::{self, Grid, GridRow, Layout};
use crate::width::display_width;
use crate::{LinkMode, RenderStats, TextOptions};

/// Width of `<hr>` when wrapping is off.
const RULE_WIDTH_NO_WRAP: usize = 40;
/// Most `option` descendants of a `select` looked at.
const MAX_SELECT_SCAN: usize = 10_000;
/// Output is written to the caller in chunks of about this size.
const CHUNK: usize = 8 * 1024;

/// One component of the line prefix.
#[derive(Debug)]
enum Margin {
    /// Spaces (`dd`, nested lists).
    Indent(usize),
    /// `> ` (`blockquote`).
    Quote,
    /// A marker on the first content line (`* `, `1. `, `## `) and `cont` spaces after it.
    Marker {
        text: String,
        width: usize,
        printed: bool,
        cont: usize,
        /// A list item (nested lists may narrow `cont`), not a heading.
        item: bool,
    },
}

/// What to do when leaving an element.
#[derive(Debug)]
enum Close {
    /// Nothing.
    None,
    /// End a block: flush, pop a margin if one was pushed, request a blank line if asked.
    Block { blank: bool, margin: bool },
    /// End preformatted content.
    Pre,
    /// End a list.
    List {
        nested: bool,
        restore: Option<(usize, usize)>,
        indent: bool,
    },
    /// Print the link number (`printed` count when the link started).
    Link(Option<String>, u64),
    /// Glue a closing mark.
    Attach(&'static str),
    /// Close a button label.
    Button,
    /// End a table.
    Table { grid: bool },
    /// End a `thead` of a grid.
    GridHead,
    /// End a grid cell.
    GridCell,
    /// End a grid caption.
    GridCaption,
}

struct Frame<'a> {
    node: NodeRef<'a>,
    close: Close,
}

/// Ordered/bullet list state.
#[derive(Debug)]
struct List {
    ordered: bool,
    next: i64,
    step: i64,
    /// Margin stack length when the list started.
    margin_base: usize,
}

/// Table mode of an open `table`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableMode {
    Grid,
    Stacked,
}

/// Buffered, budgeted writer.
struct Output<'w> {
    w: &'w mut dyn Write,
    buf: Vec<u8>,
    bytes: u64,
    lines: u64,
    max: u64,
    full: bool,
}

impl Output<'_> {
    fn line(&mut self, prefix: &str, content: &str) -> io::Result<()> {
        let n = (prefix.len() + content.len() + 1) as u64;
        if self.full || self.bytes.saturating_add(n) > self.max {
            self.full = true;
            return Ok(());
        }
        self.buf.extend_from_slice(prefix.as_bytes());
        self.buf.extend_from_slice(content.as_bytes());
        self.buf.push(b'\n');
        self.bytes += n;
        self.lines += 1;
        if self.buf.len() >= CHUNK {
            self.w.write_all(&self.buf)?;
            self.buf.clear();
        }
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        self.w.write_all(&self.buf)?;
        self.buf.clear();
        self.w.flush()
    }
}

struct Renderer<'a, 'w> {
    opts: &'a TextOptions,
    out: Output<'w>,
    main: Inline,
    /// Builder of the grid cell or caption being collected.
    capture: Option<Inline>,
    grid: Option<Grid>,
    tables: Vec<TableMode>,
    margins: Vec<Margin>,
    avail_dirty: bool,
    pending_blank: bool,
    pending_depth: usize,
    at_start: bool,
    last_blank: bool,
    pre_depth: u32,
    lists: Vec<List>,
    links: Links,
    base: Option<Url>,
    truncated: bool,
    stop: bool,
    limit: usize,
}

pub(crate) fn render(
    doc: &Document,
    opts: &TextOptions,
    w: &mut dyn Write,
) -> io::Result<RenderStats> {
    let limit = usize::try_from(opts.max_output_bytes).unwrap_or(usize::MAX);
    let mut r = Renderer {
        opts,
        out: Output {
            w,
            buf: Vec::new(),
            bytes: 0,
            lines: 0,
            max: opts.max_output_bytes,
            full: false,
        },
        main: Inline::new(None, limit),
        capture: None,
        grid: None,
        tables: Vec::new(),
        margins: Vec::new(),
        avail_dirty: true,
        pending_blank: false,
        pending_depth: 0,
        at_start: true,
        last_blank: false,
        pre_depth: 0,
        lists: Vec::new(),
        links: Links::default(),
        base: None,
        truncated: false,
        stop: false,
        limit,
    };
    if opts.links == LinkMode::Numbered {
        r.base = links::base_url(doc, opts.base_url.as_ref());
    }
    if let Some(root) = doc.get(doc.root()) {
        r.title(root)?;
        r.walk(root)?;
    }
    r.flush()?;
    r.links_section()?;
    r.out.finish()?;
    Ok(RenderStats {
        lines: r.out.lines,
        bytes: r.out.bytes,
        links: r.links.urls().len() as u32,
        truncated: r.truncated || r.out.full || r.links.full,
    })
}

impl<'a> Renderer<'a, '_> {
    // ------------------------------------------------------------------ walk

    fn walk(&mut self, root: NodeRef<'a>) -> io::Result<()> {
        let max_depth = self.opts.max_depth as usize;
        let mut stack: Vec<Frame<'a>> = Vec::new();
        let mut cur = root.first_child();
        while let Some(n) = cur {
            if self.stop || self.out.full {
                self.truncated = true;
                break;
            }
            if let Some(frame) = self.enter(n)? {
                match n.first_child() {
                    Some(c) if stack.len() < max_depth => {
                        stack.push(frame);
                        cur = Some(c);
                        continue;
                    }
                    Some(_) => {
                        self.truncated = true;
                        self.exit(frame)?;
                    }
                    None => self.exit(frame)?,
                }
            }
            let mut m = n;
            cur = loop {
                if let Some(s) = m.next_sibling() {
                    break Some(s);
                }
                match stack.pop() {
                    Some(frame) => {
                        m = frame.node;
                        self.exit(frame)?;
                    }
                    None => break None,
                }
            };
        }
        // Stopped early: close what is open so buffered content is written in order.
        while let Some(frame) = stack.pop() {
            self.exit(frame)?;
        }
        Ok(())
    }

    /// Handle entering `n`; `Some` means descend into its children and call [`Self::exit`]
    /// after them.
    fn enter(&mut self, n: NodeRef<'a>) -> io::Result<Option<Frame<'a>>> {
        match n.kind() {
            NodeKind::Text => {
                let t = n.text().unwrap_or("");
                self.inline(|i| i.text(t))?;
                Ok(None)
            }
            NodeKind::Element => self.enter_element(n),
            _ => Ok(None),
        }
    }

    fn enter_element(&mut self, n: NodeRef<'a>) -> io::Result<Option<Frame<'a>>> {
        let frame = |close| Ok(Some(Frame { node: n, close }));
        let role = roles::role(n, self.opts.scripting);
        match role {
            Role::Hidden | Role::Title => Ok(None),
            Role::Block => {
                self.block_start(true)?;
                frame(Close::Block {
                    blank: true,
                    margin: false,
                })
            }
            Role::Heading(level) => {
                self.block_start(true)?;
                let text = format!("{} ", "#".repeat(usize::from(level)));
                self.push_margin(Margin::Marker {
                    width: text.len(),
                    text,
                    printed: false,
                    cont: 0,
                    item: false,
                });
                frame(Close::Block {
                    blank: true,
                    margin: true,
                })
            }
            Role::List(kind) => self
                .enter_list(n, kind)
                .map(|c| Some(Frame { node: n, close: c })),
            Role::ListItem => {
                self.block_start(false)?;
                let text = match self.lists.last_mut() {
                    Some(l) if l.ordered => {
                        let v = n.attr(atoms::VALUE).and_then(roles::parse_int);
                        let num = v.unwrap_or(l.next);
                        l.next = num.saturating_add(l.step);
                        format!("{num}. ")
                    }
                    _ => "* ".to_owned(),
                };
                let width = display_width(&text);
                self.push_margin(Margin::Marker {
                    text,
                    width,
                    printed: false,
                    cont: width,
                    item: true,
                });
                frame(Close::Block {
                    blank: false,
                    margin: true,
                })
            }
            Role::DescList => {
                self.block_start(true)?;
                frame(Close::Block {
                    blank: true,
                    margin: false,
                })
            }
            Role::DescTerm => {
                self.block_start(false)?;
                frame(Close::Block {
                    blank: false,
                    margin: false,
                })
            }
            Role::DescDetails => {
                self.block_start(false)?;
                self.push_margin(Margin::Indent(4));
                frame(Close::Block {
                    blank: false,
                    margin: true,
                })
            }
            Role::Quote => {
                self.block_start(true)?;
                self.push_margin(Margin::Quote);
                frame(Close::Block {
                    blank: true,
                    margin: true,
                })
            }
            Role::Pre | Role::Textarea => {
                if self.capture.is_some() {
                    return frame(Close::None);
                }
                self.block_start(true)?;
                let empty = role == Role::Textarea
                    && n.children()
                        .all(|c| c.text().is_none_or(|t| t.chars().all(is_ascii_ws)));
                if empty {
                    self.inline(|i| i.atom("[_____]"))?;
                    self.block_end(true, false)?;
                    return Ok(None);
                }
                self.pre_depth += 1;
                self.main.pre = true;
                frame(Close::Pre)
            }
            Role::Rule => {
                if self.capture.is_some() {
                    self.inline(Inline::space)?;
                    return Ok(None);
                }
                self.block_start(true)?;
                let (first, _) = self.avail();
                let rule = "-".repeat(first.unwrap_or(RULE_WIDTH_NO_WRAP));
                self.emit(&rule)?;
                self.block_end(true, false)?;
                Ok(None)
            }
            Role::LineBreak => {
                self.inline(Inline::line_break)?;
                Ok(None)
            }
            Role::BreakOpportunity => {
                self.inline(Inline::wbr)?;
                Ok(None)
            }
            Role::Link => {
                if self.opts.links == LinkMode::None {
                    return frame(Close::None);
                }
                let target = links::link_target(n, self.base.as_ref());
                frame(Close::Link(target, self.printed()))
            }
            Role::Image => {
                match n.attr(atoms::ALT) {
                    None => self.inline(|i| i.atom("[image]"))?,
                    Some(alt) => {
                        let alt = collapse(alt);
                        if !alt.is_empty() {
                            let s = format!("[{alt}]");
                            self.inline(|i| i.text(&s))?;
                        }
                    }
                }
                Ok(None)
            }
            Role::Placeholder(name) => {
                let s = format!("[{name}]");
                self.inline(|i| i.atom(&s))?;
                Ok(None)
            }
            Role::Fallback(name) => {
                if has_fallback(n) {
                    return frame(Close::None);
                }
                let s = format!("[{name}]");
                self.inline(|i| i.atom(&s))?;
                Ok(None)
            }
            Role::Input => {
                self.input(n)?;
                Ok(None)
            }
            Role::Button => {
                self.inline(|i| i.open("[ "))?;
                frame(Close::Button)
            }
            Role::Select => {
                let label = select_label(n);
                let s = if label.is_empty() {
                    "[▾]".to_owned()
                } else {
                    format!("[{label} ▾]")
                };
                self.inline(|i| i.text(&s))?;
                Ok(None)
            }
            Role::Table => self
                .enter_table(n)
                .map(|c| Some(Frame { node: n, close: c })),
            Role::Caption | Role::RowGroup(_) | Role::Row | Role::Cell => self
                .enter_table_part(role)
                .map(|c| Some(Frame { node: n, close: c })),
            Role::Quotation => {
                self.inline(|i| i.open("\""))?;
                frame(Close::Attach("\""))
            }
            Role::Sup => {
                self.inline(|i| i.open("^"))?;
                frame(Close::None)
            }
            Role::Sub => {
                self.inline(|i| i.open("_"))?;
                frame(Close::None)
            }
            Role::Inline => frame(Close::None),
        }
    }

    fn exit(&mut self, frame: Frame<'a>) -> io::Result<()> {
        match frame.close {
            Close::None => Ok(()),
            Close::Block { blank, margin } => self.block_end(blank, margin),
            Close::Pre => {
                self.flush()?;
                self.pre_depth = self.pre_depth.saturating_sub(1);
                self.main.pre = self.pre_depth > 0;
                self.request_blank();
                Ok(())
            }
            Close::List {
                nested,
                restore,
                indent,
            } => {
                self.flush()?;
                if let Some((i, old)) = restore {
                    if let Some(Margin::Marker { cont, .. }) = self.margins.get_mut(i) {
                        *cont = old;
                    }
                    self.avail_dirty = true;
                }
                if indent {
                    self.pop_margin();
                }
                self.lists.pop();
                if !nested {
                    self.request_blank();
                }
                Ok(())
            }
            Close::Link(target, printed) => {
                if let Some(n) = target.and_then(|t| self.links.number(&t)) {
                    let s = format!("[{n}]");
                    // Glue the number to the link text; a link without text gets it alone.
                    if self.printed() == printed {
                        self.inline(|i| i.atom(&s))?;
                    } else {
                        self.inline(|i| i.attach(&s))?;
                    }
                }
                Ok(())
            }
            Close::Attach(s) => self.inline(|i| i.attach(s)),
            Close::Button => self.inline(|i| i.close(" ]")),
            Close::Table { grid } => {
                self.tables.pop();
                if grid {
                    if let Some(g) = self.grid.take() {
                        self.emit_grid(g)?;
                    }
                }
                self.block_end(true, false)
            }
            Close::GridHead => {
                if let Some(g) = self.grid.as_mut() {
                    g.in_head = g.in_head.saturating_sub(1);
                }
                Ok(())
            }
            Close::GridCell | Close::GridCaption => {
                let text = self
                    .capture
                    .take()
                    .map(|mut c| c.finish_single())
                    .unwrap_or_default();
                if let Some(g) = self.grid.as_mut() {
                    g.bytes = g.bytes.saturating_add(text.len());
                    if g.bytes > self.limit {
                        self.truncated = true;
                        self.stop = true;
                    }
                    if matches!(frame.close, Close::GridCaption) {
                        g.caption = Some(text);
                    } else {
                        if g.rows.is_empty() {
                            g.rows.push(GridRow::default());
                        }
                        if let Some(r) = g.rows.last_mut() {
                            r.cells.push(text);
                        }
                    }
                }
                Ok(())
            }
        }
    }

    // ------------------------------------------------------------------ elements

    fn enter_list(&mut self, n: NodeRef<'a>, kind: ListKind) -> io::Result<Close> {
        self.block_start(false)?;
        let nested = !self.lists.is_empty();
        if !nested {
            self.request_blank();
        }
        let mut restore = None;
        let mut indent = false;
        if let Some(parent) = self.lists.last() {
            let base = parent.margin_base.min(self.margins.len());
            let item = self.margins[base..]
                .iter()
                .rposition(|m| matches!(m, Margin::Marker { item: true, .. }))
                .map(|i| i + base);
            match item.and_then(|i| self.margins.get_mut(i).map(|m| (i, m))) {
                Some((i, Margin::Marker { cont, .. })) => {
                    restore = Some((i, *cont));
                    *cont = 2;
                    self.avail_dirty = true;
                }
                _ => {
                    self.push_margin(Margin::Indent(2));
                    indent = true;
                }
            }
        }
        let ordered = kind == ListKind::Ordered;
        let step = if ordered && n.attr(atoms::REVERSED).is_some() {
            -1
        } else {
            1
        };
        let start = n.attr(atoms::START).and_then(roles::parse_int);
        let next = match (start, step) {
            (Some(s), _) => s,
            (None, -1) => n.children().filter(|c| c.is_html(atoms::LI)).count() as i64,
            (None, _) => 1,
        };
        self.lists.push(List {
            ordered,
            next,
            step,
            margin_base: self.margins.len(),
        });
        Ok(Close::List {
            nested,
            restore,
            indent,
        })
    }

    fn input(&mut self, n: NodeRef<'a>) -> io::Result<()> {
        let ty = n
            .attr(atoms::TYPE)
            .map(|t| t.trim_matches(is_ascii_ws).to_ascii_lowercase())
            .unwrap_or_default();
        let value = n.attr(atoms::VALUE);
        let checked = n.attr(atoms::CHECKED).is_some();
        match ty.as_str() {
            "checkbox" => self.inline(|i| i.atom(if checked { "[x]" } else { "[ ]" })),
            "radio" => self.inline(|i| i.atom(if checked { "(*)" } else { "( )" })),
            "submit" | "reset" | "button" | "image" => {
                let label = match (value, ty.as_str()) {
                    (Some(v), _) => collapse(v),
                    (None, "submit") => "Submit".to_owned(),
                    (None, "reset") => "Reset".to_owned(),
                    (None, "image") => n
                        .attr(atoms::ALT)
                        .map(collapse)
                        .filter(|a| !a.is_empty())
                        .unwrap_or_else(|| "Submit".to_owned()),
                    (None, _) => String::new(),
                };
                self.inline(|i| {
                    i.open("[ ");
                    i.text(&label);
                    i.close(" ]");
                })
            }
            "password" => {
                let len = value.map_or(0, |v| v.chars().count());
                let s = if len == 0 {
                    "[_____]".to_owned()
                } else {
                    format!("[{}]", "*".repeat(len.min(32)))
                };
                self.inline(|i| i.atom(&s))
            }
            _ => match value.map(collapse).filter(|v| !v.is_empty()) {
                Some(v) => {
                    let s = format!("[{v}]");
                    self.inline(|i| i.text(&s))
                }
                None => self.inline(|i| i.atom("[_____]")),
            },
        }
    }

    fn enter_table(&mut self, n: NodeRef<'a>) -> io::Result<Close> {
        if self.capture.is_some() {
            // Cannot happen (a grid has no nested table); keep the content inline.
            return Ok(Close::None);
        }
        self.block_start(true)?;
        let grid = self.grid.is_none() && table::can_grid(n, self.opts.scripting);
        if grid {
            self.grid = Some(Grid::default());
            self.tables.push(TableMode::Grid);
        } else {
            self.tables.push(TableMode::Stacked);
        }
        Ok(Close::Table { grid })
    }

    fn enter_table_part(&mut self, role: Role) -> io::Result<Close> {
        let in_grid = self.tables.last() == Some(&TableMode::Grid) && self.grid.is_some();
        if in_grid {
            if self.capture.is_some() {
                return Ok(Close::None);
            }
            let g = self.grid.as_mut();
            return Ok(match (role, g) {
                (Role::RowGroup(true), Some(g)) => {
                    g.in_head += 1;
                    Close::GridHead
                }
                (Role::Row, Some(g)) => {
                    let head = g.in_head > 0;
                    g.rows.push(GridRow {
                        cells: Vec::new(),
                        head,
                    });
                    Close::None
                }
                (Role::Cell, _) => {
                    self.capture = Some(Inline::new(None, self.limit));
                    Close::GridCell
                }
                (Role::Caption, _) => {
                    self.capture = Some(Inline::new(None, self.limit));
                    Close::GridCaption
                }
                _ => Close::None,
            });
        }
        match role {
            Role::RowGroup(_) => Ok(Close::None),
            Role::Row => {
                self.block_start(false)?;
                if !self.tables.is_empty() {
                    self.request_blank();
                }
                Ok(Close::Block {
                    blank: false,
                    margin: false,
                })
            }
            _ => {
                self.block_start(false)?;
                Ok(Close::Block {
                    blank: false,
                    margin: false,
                })
            }
        }
    }

    fn emit_grid(&mut self, mut g: Grid) -> io::Result<()> {
        if let Some(c) = g.caption.take().filter(|c| !c.is_empty()) {
            self.flush()?;
            self.inline(|i| i.text(&c))?;
            self.flush()?;
        }
        let (first, rest) = self.avail();
        let avail = match (first, rest) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match g.layout(avail) {
            Layout::Grid(lines) => {
                for l in &lines {
                    self.emit(l)?;
                }
            }
            Layout::Stacked(rows) => {
                for row in rows {
                    self.request_blank();
                    for cell in row.iter().filter(|c| !c.is_empty()) {
                        self.inline(|i| i.text(cell))?;
                        self.flush()?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The first `title` element in tree order, collapsed, as the first line and a `=` rule.
    fn title(&mut self, root: NodeRef<'a>) -> io::Result<()> {
        let Some(t) = root.descendants().find(|n| n.is_html(atoms::TITLE)) else {
            return Ok(());
        };
        let mut raw = String::new();
        for c in t.children() {
            if let Some(s) = c.text().filter(|_| c.kind() == NodeKind::Text) {
                if raw.len() + s.len() > self.limit {
                    self.truncated = true;
                    break;
                }
                raw.push_str(s);
            }
        }
        let text = collapse(&raw);
        if text.is_empty() {
            return Ok(());
        }
        let rule = "=".repeat(display_width(&text));
        self.emit(&text)?;
        self.emit(&rule)?;
        self.request_blank();
        Ok(())
    }

    fn links_section(&mut self) -> io::Result<()> {
        if self.links.urls().is_empty() {
            return Ok(());
        }
        self.request_blank();
        self.emit("Links:")?;
        let urls = std::mem::take(&mut self.links);
        for (i, u) in urls.urls().iter().enumerate() {
            self.emit(&format!("[{}] {u}", i + 1))?;
        }
        self.links = urls;
        Ok(())
    }

    // ------------------------------------------------------------------ blocks and lines

    /// Run an inline operation on the current flow: the grid cell being collected, nothing
    /// between grid cells, or the main flow (whose finished lines are written at once).
    fn inline(&mut self, f: impl FnOnce(&mut Inline)) -> io::Result<()> {
        if let Some(c) = self.capture.as_mut() {
            f(c);
            if c.overflow {
                self.truncated = true;
                self.stop = true;
            }
            return Ok(());
        }
        if self.grid.is_some() {
            return Ok(());
        }
        self.prepare_avail();
        f(&mut self.main);
        if self.main.overflow {
            self.truncated = true;
            self.stop = true;
        }
        self.drain()
    }

    /// Characters printed by the current flow so far.
    fn printed(&self) -> u64 {
        self.capture
            .as_ref()
            .map_or(self.main.printed, |c| c.printed)
    }

    fn prepare_avail(&mut self) {
        if self.avail_dirty {
            let (first, rest) = self.avail();
            self.main.set_avail(first, rest);
            self.avail_dirty = false;
        }
    }

    /// Line width for the next content line and for the lines after it.
    fn avail(&self) -> (Option<usize>, Option<usize>) {
        let width = usize::from(self.opts.width);
        if width == 0 {
            return (None, None);
        }
        let (mut first, mut rest) = (0usize, 0usize);
        for m in &self.margins {
            let (f, r) = match m {
                Margin::Indent(n) => (*n, *n),
                Margin::Quote => (2, 2),
                Margin::Marker {
                    width,
                    printed,
                    cont,
                    ..
                } => (if *printed { *cont } else { *width }, *cont),
            };
            first = first.saturating_add(f);
            rest = rest.saturating_add(r);
        }
        (
            Some(width.saturating_sub(first).max(1)),
            Some(width.saturating_sub(rest).max(1)),
        )
    }

    fn drain(&mut self) -> io::Result<()> {
        if self.main.ready.is_empty() {
            return Ok(());
        }
        let lines = std::mem::take(&mut self.main.ready);
        for l in &lines {
            self.emit(l)?;
        }
        Ok(())
    }

    /// Finish the current line.
    fn flush(&mut self) -> io::Result<()> {
        if let Some(c) = self.capture.as_mut() {
            c.space();
            return Ok(());
        }
        if self.grid.is_some() || self.main.is_idle() {
            return Ok(());
        }
        self.prepare_avail();
        self.main.flush();
        self.drain()
    }

    fn block_start(&mut self, blank: bool) -> io::Result<()> {
        self.flush()?;
        if blank {
            self.request_blank();
        }
        Ok(())
    }

    fn block_end(&mut self, blank: bool, margin: bool) -> io::Result<()> {
        self.flush()?;
        if margin {
            self.pop_margin();
        }
        if blank {
            self.request_blank();
        }
        Ok(())
    }

    fn push_margin(&mut self, m: Margin) {
        self.margins.push(m);
        self.avail_dirty = true;
    }

    fn pop_margin(&mut self) {
        self.margins.pop();
        self.avail_dirty = true;
    }

    fn request_blank(&mut self) {
        if self.capture.is_some() || self.grid.is_some() {
            return;
        }
        let d = self.margins.len();
        if self.pending_blank {
            self.pending_depth = self.pending_depth.min(d);
        } else {
            self.pending_blank = true;
            self.pending_depth = d;
        }
    }

    /// The prefix of a line with the first `depth` margins. A content line prints pending
    /// list markers (and marks them printed); a blank line prints spaces in their place.
    fn prefix(&mut self, depth: usize, content: bool) -> String {
        let mut p = String::new();
        let mut printed_marker = false;
        for m in self.margins.iter_mut().take(depth) {
            match m {
                Margin::Indent(n) => p.extend(std::iter::repeat_n(' ', *n)),
                Margin::Quote => p.push_str("> "),
                Margin::Marker {
                    text,
                    printed,
                    cont,
                    ..
                } => {
                    if content && !*printed {
                        p.push_str(text);
                        *printed = true;
                        printed_marker = true;
                    } else {
                        p.extend(std::iter::repeat_n(' ', *cont));
                    }
                }
            }
        }
        if printed_marker {
            self.avail_dirty = true;
        }
        p
    }

    /// Write one content line (an empty one is a blank line) with its margins, after the
    /// pending blank line if any.
    fn emit(&mut self, content: &str) -> io::Result<()> {
        let empty = content.is_empty();
        if self.at_start && empty {
            return Ok(());
        }
        if self.pending_blank && !self.at_start && !self.last_blank && !empty {
            let depth = self.pending_depth.min(self.margins.len());
            let p = self.prefix(depth, false);
            self.out.line(p.trim_end(), "")?;
        }
        self.pending_blank = false;
        let p = self.prefix(self.margins.len(), !empty);
        if empty {
            self.out.line(p.trim_end(), "")?;
        } else {
            self.out.line(&p, content)?;
        }
        self.at_start = false;
        self.last_blank = empty;
        Ok(())
    }
}

/// `object`/`canvas`/`video` with fallback content: a child element other than `source`,
/// `track` and `param`, or non-whitespace text.
fn has_fallback(n: NodeRef<'_>) -> bool {
    n.children().any(|c| match c.kind() {
        NodeKind::Element => {
            !(c.is_html(atoms::SOURCE) || c.is_html(atoms::TRACK) || c.is_html(atoms::PARAM))
        }
        NodeKind::Text => !c.text().unwrap_or("").chars().all(is_ascii_ws),
        _ => false,
    })
}

/// Label of the selected option (the last `option` with `selected`, else the first option):
/// its `label` attribute, else its text.
fn select_label(select: NodeRef<'_>) -> String {
    let mut first = None;
    let mut chosen = None;
    for n in select
        .descendants()
        .take(MAX_SELECT_SCAN)
        .filter(|n| n.is_html(atoms::OPTION))
    {
        first = first.or(Some(n));
        if n.attr(atoms::SELECTED).is_some() {
            chosen = Some(n);
        }
    }
    let Some(opt) = chosen.or(first) else {
        return String::new();
    };
    if let Some(l) = opt
        .attr(atoms::LABEL)
        .map(collapse)
        .filter(|l| !l.is_empty())
    {
        return l;
    }
    let mut raw = String::new();
    for t in opt
        .descendants()
        .take(MAX_SELECT_SCAN)
        .filter(|t| t.kind() == NodeKind::Text)
    {
        raw.push_str(t.text().unwrap_or(""));
        if raw.len() > 4096 {
            break;
        }
    }
    collapse(&raw)
}
