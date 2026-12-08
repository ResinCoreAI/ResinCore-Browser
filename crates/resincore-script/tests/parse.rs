//! Front-end behaviour: AST shape, ASI, regex/divide, templates, early errors, the tokenizer,
//! and tree invariants over the vendored test262 corpus.

use std::path::{Path, PathBuf};

use resincore_script::lexer::{Tok, tokenize};
use resincore_script::{Ast, ErrorKind, ParseLimits, SyntaxError, parse_module, parse_script};

fn script(src: &str) -> Ast {
    parse_script(src, &ParseLimits::default()).unwrap_or_else(|e| panic!("{src:?}: {e}"))
}

fn module(src: &str) -> Ast {
    parse_module(src, &ParseLimits::default()).unwrap_or_else(|e| panic!("{src:?}: {e}"))
}

fn script_err(src: &str) -> SyntaxError {
    match parse_script(src, &ParseLimits::default()) {
        Ok(ast) => panic!("{src:?} parsed: {}", ast.dump()),
        Err(e) => e,
    }
}

fn module_err(src: &str) -> SyntaxError {
    match parse_module(src, &ParseLimits::default()) {
        Ok(ast) => panic!("{src:?} parsed as a module: {}", ast.dump()),
        Err(e) => e,
    }
}

/// `(program …)` body of a script's dump.
fn body(src: &str) -> String {
    let d = script(src).dump();
    d.strip_prefix("(program ")
        .and_then(|d| d.strip_suffix(')'))
        .unwrap_or(&d)
        .to_string()
}

#[test]
fn operator_precedence_and_associativity() {
    let cases = [
        (
            "a + b * c;",
            "(expr (binary Add (id a) (binary Mul (id b) (id c))))",
        ),
        (
            "a - b - c;",
            "(expr (binary Sub (binary Sub (id a) (id b)) (id c)))",
        ),
        (
            "a ** b ** c;",
            "(expr (binary Exp (id a) (binary Exp (id b) (id c))))",
        ),
        (
            "(-a) ** b;",
            "(expr (binary Exp (unary Minus paren (id a)) (id b)))",
        ),
        (
            "a || b && c;",
            "(expr (logical Or (id a) (logical And (id b) (id c))))",
        ),
        (
            "a ?? (b || c);",
            "(expr (logical Coalesce (id a) (logical Or paren (id b) (id c))))",
        ),
        (
            "x = a ? b : c ? d : e;",
            "(expr (assign Assign (id x) (cond (id a) (id b) (cond (id c) (id d) (id e)))))",
        ),
        (
            "a = b = c;",
            "(expr (assign Assign (id a) (assign Assign (id b) (id c))))",
        ),
        ("a, b;", "(expr (seq (id a) (id b)))"),
        ("!typeof a;", "(expr (unary Not (unary Typeof (id a))))"),
        ("a in b;", "(expr (binary In (id a) (id b)))"),
        ("new a.b(c);", "(expr (new (member (id a) (id b)) (id c)))"),
        ("new a().b;", "(expr (member (new (id a)) (id b)))"),
    ];
    for (src, want) in cases {
        assert_eq!(body(src), want, "{src}");
    }
}

#[test]
fn declarations_patterns_and_functions() {
    assert_eq!(
        body("let {a, b: [c = 1, ...d]} = o;"),
        "(decl Let (declarator (object-pattern (prop Init shorthand (id a) (id a)) \
         (prop Init (id b) (array-pattern (assign-pattern (id c) (num 1)) (rest (id d))))) (id o)))"
    );
    assert_eq!(
        body("[a, , b] = c;"),
        "(expr (assign Assign (array-pattern (id a) (hole) (id b)) (id c)))"
    );
    assert_eq!(
        body("async function f() { await x; }"),
        "(function async declaration simple (id f) (expr (await (id x))))"
    );
    assert_eq!(
        body("(a, b) => a;"),
        "(expr (function arrow expression simple (id a) (id b) (id a)))"
    );
    assert_eq!(
        body("function* g() { yield* x; }"),
        "(function generator declaration simple (id g) (expr (yield* (id x))))"
    );
    let d = body("class A extends B { constructor() { super(); } static get x() {} }");
    assert!(
        d.starts_with("(class extends (id A) (id B) (method Constructor"),
        "{d}"
    );
    assert!(d.contains("(method Get static (id x)"), "{d}");
    assert!(d.contains("(call (super))"), "{d}");
}

#[test]
fn optional_chaining_bigint_and_literals() {
    assert_eq!(
        body("a?.b?.(c) ?? d;"),
        "(expr (logical Coalesce (chain (call optional (member optional (id a) (id b)) (id c))) (id d)))"
    );
    assert_eq!(
        body("a?.[0];"),
        "(expr (chain (member computed optional (id a) (num 0))))"
    );
    // `?.` followed by a digit is a conditional.
    assert_eq!(body("a?.5:b;"), "(expr (cond (id a) (num 0.5) (id b)))");
    assert_eq!(body("10n;"), "(expr (bigint 10))");
    assert_eq!(body("0x10;"), "(expr (num 16))");
    assert_eq!(body("'\\x41\\u{1F600}';"), "(directive (str \"A😀\"))");
}

#[test]
fn automatic_semicolon_insertion() {
    assert_eq!(
        body("a\n++b"),
        "(expr (id a)) (expr (update Increment prefix (id b)))"
    );
    assert_eq!(body("a\n(b)"), "(expr (call (id a) (id b)))");
    assert_eq!(
        body("function f() { return\na }"),
        "(function declaration simple (id f) (return) (expr (id a)))"
    );
    assert_eq!(body("{ a } b"), "(block (expr (id a))) (expr (id b))");
    assert_eq!(
        body("do ; while (0) a"),
        "(do-while (empty) (num 0)) (expr (id a))"
    );
    assert_eq!(
        body("a\n?.b"),
        "(expr (chain (member optional (id a) (id b))))"
    );
    assert_eq!(script_err("throw\na;").kind, ErrorKind::Syntax);
    assert_eq!(script_err("a b").kind, ErrorKind::Syntax);
    assert_eq!(script_err("for (a\nb\n) ;").kind, ErrorKind::Syntax);
    // No ASI before `=>` after a line break.
    assert_eq!(script_err("a\n=> 1").kind, ErrorKind::Syntax);
}

#[test]
fn regex_versus_division() {
    assert_eq!(
        body("a = b / c / d;"),
        "(expr (assign Assign (id a) (binary Div (binary Div (id b) (id c)) (id d))))"
    );
    assert_eq!(
        body("x = /=/g;"),
        "(expr (assign Assign (id x) (regexp /=/g)))"
    );
    assert_eq!(
        body("if (x) /re/.test(y);"),
        "(if (id x) (expr (call (member (regexp /re/) (id test)) (id y))))"
    );
    assert_eq!(
        body("(a) / b / g;"),
        "(expr (binary Div (binary Div (id a paren) (id b)) (id g)))"
    );
    assert_eq!(body("{} /a/;"), "(block) (expr (regexp /a/))");
    assert_eq!(
        body("a++ / 2;"),
        "(expr (binary Div (update Increment postfix (id a)) (num 2)))"
    );
    assert_eq!(
        body("x = /[/]\\//imsuy;"),
        "(expr (assign Assign (id x) (regexp /[/]\\//imsuy)))"
    );
    assert_eq!(script_err("/a/gg;").kind, ErrorKind::Syntax);
    assert_eq!(script_err("/a/x;").kind, ErrorKind::Syntax);
    assert_eq!(script_err("/a\n/;").kind, ErrorKind::Syntax);
}

#[test]
fn template_literals() {
    assert_eq!(
        body("tag`a${b}c`;"),
        "(expr (tagged (id tag) (template (quasi \"a\") (id b) (quasi \"c\"))))"
    );
    assert_eq!(
        body("`a${`b${c}`}`;"),
        "(expr (template (quasi \"a\") (template (quasi \"b\") (id c) (quasi \"\")) (quasi \"\")))"
    );
    // CR and CRLF in the raw text become LF.
    assert_eq!(
        body("`a\r\nb\rc`;"),
        "(expr (template (quasi \"a\\nb\\nc\")))"
    );
    // Tagged templates may hold invalid escapes; untagged ones may not.
    assert_eq!(
        body("tag`\\unicode`;"),
        "(expr (tagged (id tag) (template (quasi \"\\\\unicode\" invalid-escape))))"
    );
    assert_eq!(script_err("`\\unicode`;").kind, ErrorKind::Syntax);
    assert_eq!(script_err("`a${b`;").kind, ErrorKind::Syntax);
    assert_eq!(script_err("a?.b`c`;").kind, ErrorKind::Syntax);
}

#[test]
fn early_errors() {
    let scripts = [
        "let let = 1;",
        "let a; let a;",
        "let a; var a;",
        "const a;",
        "'use strict'; with (a) {}",
        "'use strict'; var eval;",
        "'use strict'; 010;",
        "'use strict'; '\\08';",
        "function f(a, a) { 'use strict'; }",
        "function f(a = 1) { 'use strict'; }",
        "(a, a) => 1;",
        "break;",
        "while (0) continue x;",
        "a: a: ;",
        "return;",
        "({a = 1});",
        "({a: 1} = b);",
        "a ?? b || c;",
        "-a ** b;",
        "1 = a;",
        "a++ = b;",
        "class A { constructor() {} constructor() {} }",
        "class A { static prototype() {} }",
        "class A { constructor() { super(); } }",
        "function f() { super.x; }",
        "new.target;",
        "function* g(a = yield) {}",
        "async function f(a = await 1) {}",
        "async (await) => 1;",
        "import x from 'm';",
        "export var a;",
        "01n;",
        "for (let x of a, b) ;",
        "for (let let of a) ;",
        "try {} catch (e) { let e; }",
        "if (a) class B {}",
        "label: function* g() {}",
        "'use strict'; delete a;",
        "'use strict'; delete ((a));",
    ];
    for src in scripts {
        let e = script_err(src);
        assert_eq!(e.kind, ErrorKind::Syntax, "{src}: {e}");
    }
    let modules = [
        "await = 1;",
        "var await;",
        "export { x };",
        "var a; export { a, a };",
        "export default 1; export default 2;",
        "<!-- comment",
        "with (a) {}",
        "import { a, a } from 'm';",
        "function f() { import x from 'm'; }",
    ];
    for src in modules {
        let e = module_err(src);
        assert_eq!(e.kind, ErrorKind::Syntax, "{src}: {e}");
    }
}

#[test]
fn es2022_syntax_parses() {
    // WP-B4 (phase-4 design §21 item 3): the ES2021–ES2023 syntax production bundles ship.
    for src in [
        "class A { x = 1; }",
        "class A { #x() {} }",
        "class A { static {} }",
        "class A { #x; m(o) { return #x in o; } }",
        "a ||= b;",
        "a &&= b;",
        "a ??= b;",
        "1_000;",
        "#!/usr/bin/env node
1;",
    ] {
        script(src);
    }
    // Still out of scope: top-level await.
    assert_eq!(module_err("await x;").kind, ErrorKind::Syntax);
}

#[test]
fn sloppy_mode_and_annex_b() {
    for src in [
        "with (a) {}",
        "var let = 1, yield = 2, await = 3, static = 4;",
        "if (a) function f() {}",
        "label: function f() {}",
        "for (var x = 1 in o) ;",
        "<!-- html comment\na;",
        "--> html close comment at the start\na;",
        "a; /* x\n */ --> also after a multi-line comment\n",
        "010 + 08;",
        "'\\08';",
        "f() = 1;",
        "function f(a, a) {}",
        "let\nx = 1;",
        "async\nfunction f() {}",
    ] {
        script(src);
    }
    assert!(!script("a;").is_strict());
    assert!(script("'use strict'; a;").is_strict());
    let m =
        module("import x, { y as z } from 'm'; export default function () {} export * from 'n';");
    assert!(m.is_module() && m.is_strict());
    assert_eq!(
        module("export { a as b }; var a;").dump(),
        "(program (export (export-spec a b)) (decl Var (declarator (id a))))"
    );
}

#[test]
fn error_positions_are_utf16_lines_and_columns() {
    let e = script_err("a;\n'😀' +;");
    assert_eq!((e.line, e.column), (2, 7), "{e}");
    assert_eq!(e.offset, 11);
    assert!(e.to_string().starts_with("2:7: "), "{e}");
    let e = script_err("a\r\nb\u{2028}c d");
    assert_eq!((e.line, e.column), (3, 3), "{e}");
}

#[test]
fn tokenizer_kinds_and_positions() {
    let toks = tokenize(
        "a = b / c;\nx = /re/g`t${1}u`",
        &ParseLimits::default(),
        false,
    )
    .expect("tokenize");
    let kinds: Vec<Tok> = toks.iter().map(|t| t.kind).collect();
    assert_eq!(
        kinds,
        [
            Tok::Ident,
            Tok::Eq,
            Tok::Ident,
            Tok::Slash,
            Tok::Ident,
            Tok::Semi,
            Tok::Ident,
            Tok::Eq,
            Tok::RegExp,
            Tok::Template,
            Tok::Number,
            Tok::Template,
            Tok::Eof,
        ]
    );
    assert!(toks[6].newline_before && !toks[5].newline_before);
    assert_eq!((toks[8].start, toks[8].end), (15, 20));
    let e = tokenize("'unterminated", &ParseLimits::default(), false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Syntax);
    // HTML-like comments exist only in scripts.
    assert_eq!(
        tokenize("<!--x", &ParseLimits::default(), false)
            .unwrap()
            .len(),
        1
    );
    assert!(
        tokenize("<!--x", &ParseLimits::default(), true)
            .unwrap()
            .len()
            > 1
    );
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|e| e == "js") {
            out.push(p);
        }
    }
}

/// Every parsed test262 file gives a tree: each node is reached once from the root, spans lie
/// inside the source, and parsing is deterministic.
#[test]
fn tree_invariants_over_test262() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/test262/test");
    let mut files = Vec::new();
    walk(&root, &mut files);
    assert!(files.len() > 1000);
    let mut parsed = 0;
    for path in files {
        let Ok(src) = std::fs::read_to_string(&path) else {
            continue;
        };
        for is_module in [false, true] {
            let parse = if is_module {
                parse_module
            } else {
                parse_script
            };
            let Ok(ast) = parse(&src, &ParseLimits::default()) else {
                continue;
            };
            parsed += 1;
            let count = ast.nodes().len();
            let mut seen = vec![false; count];
            let mut stack = vec![ast.root()];
            let mut kids = Vec::new();
            let mut reached = 0;
            while let Some(id) = stack.pop() {
                assert!(!seen[id.index()], "{}: node reached twice", path.display());
                seen[id.index()] = true;
                reached += 1;
                let span = ast.node(id).span;
                assert!(span.start <= span.end && span.end as usize <= src.len());
                kids.clear();
                ast.children(id, &mut kids);
                stack.extend_from_slice(&kids);
            }
            assert!(reached <= count);
            let again = parse(&src, &ParseLimits::default()).expect("second parse");
            assert_eq!(again.dump(), ast.dump(), "{}", path.display());
        }
    }
    assert!(parsed > 4000, "{parsed}");
}

/// The standalone tokenizer over the corpus: tokens in order, inside the source, on character
/// boundaries, one end-of-input token last.
#[test]
fn tokenizer_invariants_over_test262() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/test262/test");
    let mut files = Vec::new();
    walk(&root, &mut files);
    for path in files {
        let Ok(src) = std::fs::read_to_string(&path) else {
            continue;
        };
        for is_module in [false, true] {
            match tokenize(&src, &ParseLimits::default(), is_module) {
                Ok(toks) => {
                    let mut prev = 0;
                    for (i, t) in toks.iter().enumerate() {
                        assert!(prev <= t.start && t.start <= t.end, "{}", path.display());
                        assert!(src.is_char_boundary(t.start as usize));
                        assert!(src.is_char_boundary(t.end as usize));
                        assert_eq!(t.kind == Tok::Eof, i + 1 == toks.len());
                        prev = t.end;
                    }
                }
                Err(e) => assert!(e.offset as usize <= src.len()),
            }
        }
    }
}

/// Truncated and spliced corpus files: the parser returns (never panics) and errors point
/// inside the source. Every 8th file, cut at 15 points; `RESINCORE_MUTATE_ALL=1` takes every file.
#[test]
fn mutated_corpus_never_panics() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/test262/test");
    let mut files = Vec::new();
    walk(&root, &mut files);
    let stride = if std::env::var_os("RESINCORE_MUTATE_ALL").is_some() {
        1
    } else {
        8
    };
    let sources: Vec<String> = files
        .iter()
        .step_by(stride)
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect();
    for (n, src) in sources.iter().enumerate() {
        let other = &sources[(n * 7 + 3) % sources.len()];
        for k in 1..16 {
            let mut cut = src.len() * k / 16;
            while !src.is_char_boundary(cut) {
                cut -= 1;
            }
            let mut ocut = other.len() * (16 - k) / 16;
            while !other.is_char_boundary(ocut) {
                ocut -= 1;
            }
            let spliced = format!("{}{}", &src[..cut], &other[ocut..]);
            for text in [&src[..cut], spliced.as_str()] {
                for parse in [parse_script, parse_module] {
                    if let Err(e) = parse(text, &ParseLimits::default()) {
                        assert!(e.offset as usize <= text.len(), "{e}");
                    }
                }
            }
        }
    }
}
