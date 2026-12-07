//! `idna.ascii_fast_path_allocs`: heap allocations of `Url::parse` for URLs whose host is
//! ASCII without `xn--` labels, the UTS #46 fast path (design §10.4 step 0, gate: no more
//! than the baseline).
//!
//! `domain_to_ascii` is private to `resincore-url`, so this measures whole `Url::parse` calls;
//! phase 0 makes one allocation per `Url`, and anything above that comes from host
//! processing. `idna.thai_host_allocs` is the same for Thai hosts (information only).

use resincore_url::Url;

use crate::harness::Ctx;

/// ASCII hosts: mixed case, ports, trailing dot, many labels, the updater's kind of URL.
const ASCII_URLS: &[&str] = &[
    "https://www.example.com/",
    "http://example.co.th/path/to/page.html?q=1#top",
    "https://WWW.EXAMPLE.ORG:8443/a/b",
    "https://sub.domain.example.net/",
    "http://localhost:8080/",
    "https://updates.example.com/resincore-update.json",
    "https://a.b.c.d.e.example/x?y=z",
    "https://example.com./trailing-dot",
];

/// Hosts that take the full UTS #46 path.
const THAI_URLS: &[&str] = &["http://ทดสอบ.ไทย/", "https://ภาษาไทย.example.co.th/หน้า"];

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let ascii = parse_all(ctx, ASCII_URLS)?;
    ctx.det(
        "idna.ascii_fast_path_allocs",
        "count",
        ascii.0 as f64,
        ascii.1,
    );
    let thai = parse_all(ctx, THAI_URLS)?;
    ctx.det("idna.thai_host_allocs", "count", thai.0 as f64, thai.1);
    Ok(())
}

/// Total allocations of parsing every URL once, and whether runs agreed.
fn parse_all(ctx: &mut Ctx<'_>, urls: &[&str]) -> Result<(u64, bool), String> {
    let m = ctx.measure(|| {
        let mut len = 0usize;
        for input in urls {
            let url = Url::parse(input).map_err(|e| format!("{input}: {e:?}"))?;
            len += url.as_str().len();
        }
        Ok(len)
    })?;
    Ok((m.usage.allocs, m.usage_stable))
}
