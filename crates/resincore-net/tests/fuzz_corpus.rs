//! Runs the bodies of the fuzz targets `cookie_parse`, `cache_headers` and `hsts_header`
//! (phase-3 design §18) over a small seed corpus and deterministic mutations of it, so their
//! invariants are checked by every `cargo test`, not only under `cargo fuzz`.

use resincore_net::{cache, cookie, hsts};

const COOKIE_SEEDS: &[&str] = &[
    "SID=31d4d96e407aad42",
    "SID=31d4d96e407aad42; Path=/; Domain=example.com",
    "SID=31d4d96e407aad42; Path=/; Secure; HttpOnly",
    "lang=en-US; Path=/; Domain=example.com",
    "lang=en-US; Expires=Wed, 09 Jun 2021 10:18:14 GMT",
    "lang=; Expires=Sun, 06 Nov 1994 08:49:37 GMT",
    "a=b; Max-Age=-1\nc=d; Max-Age=99999999999999999999",
    "__Host-x=1; Secure; Path=/\n__Secure-y=2; Secure; Domain=github.io",
    "n=v; SameSite=None; Secure\nm=v; SameSite=Strict\nnovalue",
    "=; ; ;;\n\t=\t\n=__Host-x",
    "x=y; Domain=.co.uk; Path=relative; Expires=Thu, 30 Feb 2023 00:00:00",
    "a=1\na=2; Path=/a\na=3; Domain=www.example.com",
];

const CACHE_SEEDS: &[&str] = &[
    "Cache-Control: max-age=60\nDate: Sun, 06 Nov 1994 08:49:37 GMT",
    "Cache-Control: no-store\nETag: \"x\"",
    "Cache-Control: no-cache, max-age=\"5\"\nETag: W/\"1\"\nAge: 99999999999999999999999",
    "Expires: 0\nLast-Modified: Sun, 06 Nov 1994 08:49:37 GMT",
    "Vary: *\nCache-Control: public",
    "Vary: Accept-Language, Accept\nAccept-Language: th\nCache-Control: max-age=1",
    "Last-Modified: Thu, 01 Jan 1970 00:00:00 GMT\nDate: Wed, 09 Jun 2021 10:18:14 GMT",
    "PTNCACH1\0\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0",
];

const HSTS_SEEDS: &[&str] = &[
    "max-age=31536000",
    "max-age=15768000 ; includeSubDomains",
    "max-age=\"0\"",
    "includeSubDomains; max-age=1; max-age=2",
    "max-age=1; preload; foo=\"a;b\"",
    "max-age=99999999999999999999999999; INCLUDESUBDOMAINS",
    "max-age=\"1\\\"\"; includeSubDomains=x",
    ";;;",
];

/// xorshift64: a fixed sequence, so failures reproduce.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Byte flips, insertions of interesting bytes, deletions, splices with another seed.
fn mutate(rng: &mut Rng, seed: &[u8], other: &[u8]) -> Vec<u8> {
    const SPICE: &[u8] = b";=,\"\\\n\r\t\0 .-*%\x7f\xff\xc3";
    let mut v = seed.to_vec();
    for _ in 0..1 + rng.below(6) {
        match rng.below(5) {
            0 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] ^= 1 << rng.below(8);
            }
            1 => {
                let i = rng.below(v.len() + 1);
                v.insert(i, SPICE[rng.below(SPICE.len())]);
            }
            2 if !v.is_empty() => {
                let i = rng.below(v.len());
                v.remove(i);
            }
            3 => {
                let cut = rng.below(other.len() + 1);
                v.extend_from_slice(&other[cut..]);
            }
            _ => {
                let i = rng.below(v.len() + 1);
                let digits = b"0123456789";
                for _ in 0..rng.below(24) {
                    v.insert(i, digits[rng.below(10)]);
                }
            }
        }
    }
    v
}

fn run(seeds: &[&str], body: fn(&[u8]), rounds: usize) {
    for s in seeds {
        body(s.as_bytes());
    }
    body(b"");
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..rounds {
        let a = seeds[rng.below(seeds.len())].as_bytes();
        let b = seeds[rng.below(seeds.len())].as_bytes();
        body(&mutate(&mut rng, a, b));
    }
    // A long input of random bytes.
    let noise: Vec<u8> = (0..20_000).map(|_| rng.next() as u8).collect();
    body(&noise);
}

#[test]
fn cookie_parse_corpus() {
    run(COOKIE_SEEDS, cookie::fuzz_cookie_parse, 3000);
}

#[test]
fn cache_headers_corpus() {
    run(CACHE_SEEDS, cache::fuzz_cache_headers, 3000);
}

#[test]
fn hsts_header_corpus() {
    run(HSTS_SEEDS, hsts::fuzz_hsts_header, 3000);
}
