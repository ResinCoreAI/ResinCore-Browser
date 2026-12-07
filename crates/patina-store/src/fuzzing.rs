//! Body of the fuzz target `store_records` (design §18), here so that a normal test can run
//! it over a corpus. Not part of the stable API.
//!
//! [`store_records`] treats its input as a table file in three ways: as-is (checked against
//! every table's header); with byte 0 choosing a table and the rest following a valid header
//! (so the fuzzer reaches the record scanner without guessing the magic); and with byte 0
//! choosing a table and the rest parsed as `kind | len u16 | payload` chunks that are framed
//! with correct checksums (so arbitrary payloads reach the typed decoders).
//! It also decodes the input as a session stub. Invariants, besides not panicking:
//!
//! - records are contiguous from the header, each of kind ≠ 0 and payload ≤ 1 MiB, and
//!   re-encoding them reproduces the file up to the valid length byte for byte;
//! - the live bytes of the replayed map never exceed the valid length;
//! - compaction preserves data: the map re-encoded as a new file (what compaction writes) is
//!   exactly `live_bytes` long and replays to the same entries.

use crate::codec::Writer;
use crate::log::{HEADER_LEN, MAX_PAYLOAD, Records, check_header, encode_frame, header};
use crate::table::{Replay, Schema};
use crate::{bookmarks, cache, cookies, downloads, history, hsts, session, settings};

/// Number of tables the synthesized-header mode picks from.
const TABLES: u8 = 8;

/// Runs every check on `data`; panics if an invariant fails.
pub fn store_records(data: &[u8]) {
    let _ = session::decode_stub(data);
    for t in 0..TABLES {
        check_table(t, data);
    }
    if let Some((&sel, rest)) = data.split_first() {
        let t = sel % TABLES;
        let mut file = header(tag_of(t)).to_vec();
        file.extend_from_slice(rest);
        check_table(t, &file);
        // Third mode: frame the payloads with correct checksums, so that every input reaches
        // the payload decoders instead of failing the CRC.
        check_table(t, &reframe(t, rest));
    }
}

/// Parses `data` as chunks of `kind u8 | len u16 LE | payload` (length clipped to what is
/// left; kind 0 becomes 1) and writes them as a table file with valid frames.
fn reframe(t: u8, mut data: &[u8]) -> Vec<u8> {
    let mut file = header(tag_of(t)).to_vec();
    while let Some((&kind, rest)) = data.split_first() {
        let (len, rest) = match rest {
            [a, b, rest @ ..] => (usize::from(u16::from_le_bytes([*a, *b])), rest),
            _ => (rest.len(), &[][..]),
        };
        let len = len.min(rest.len());
        let (payload, rest) = rest.split_at(len);
        encode_frame(&mut file, kind.max(1), payload).expect("payload under the cap");
        data = rest;
    }
    file
}

fn tag_of(t: u8) -> [u8; 4] {
    match t {
        0 => history::HistorySchema::TAG,
        1 => cookies::CookieSchema::TAG,
        2 => hsts::HstsSchema::TAG,
        3 => session::SessionSchema::TAG,
        4 => bookmarks::BookmarkSchema::TAG,
        5 => downloads::DownloadSchema::TAG,
        6 => settings::SettingsSchema::TAG,
        _ => cache::CacheSchema::TAG,
    }
}

fn check_table(t: u8, file: &[u8]) {
    match t {
        0 => check::<history::HistorySchema>(file),
        1 => check::<cookies::CookieSchema>(file),
        2 => check::<hsts::HstsSchema>(file),
        3 => check::<session::SessionSchema>(file),
        4 => check::<bookmarks::BookmarkSchema>(file),
        5 => check::<downloads::DownloadSchema>(file),
        6 => check::<settings::SettingsSchema>(file),
        _ => check::<cache::CacheSchema>(file),
    }
}

/// Every entry encoded as a put payload, sorted (a canonical form of the map).
fn canonical<S: Schema>(r: &Replay<S>) -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = r
        .iter()
        .map(|(k, val)| {
            let mut w = Writer::new();
            S::encode_key(k, &mut w).expect("a decoded key re-encodes");
            S::encode_value(val, &mut w).expect("a decoded value re-encodes");
            w.into_bytes()
        })
        .collect();
    v.sort();
    v
}

fn check<S: Schema>(file: &[u8]) {
    if check_header(file, S::TAG) != crate::log::HeaderCheck::Valid {
        return;
    }
    let mut replay = Replay::<S>::default();
    let mut again = Vec::new();
    let mut expect_at = HEADER_LEN;
    let mut recs = Records::new(file, HEADER_LEN);
    for r in &mut recs {
        assert_eq!(r.offset, expect_at, "records are contiguous");
        assert_ne!(r.kind, 0);
        assert!(r.payload.len() <= MAX_PAYLOAD);
        expect_at += r.frame_len();
        encode_frame(&mut again, r.kind, r.payload).expect("a valid record re-encodes");
        replay.apply(r);
    }
    let valid = recs.valid_len();
    assert_eq!(valid, expect_at);
    assert!(valid <= file.len());
    assert_eq!(
        &file[HEADER_LEN..valid],
        again.as_slice(),
        "re-encoding reproduces the file"
    );
    assert!(replay.live_bytes() <= (valid - HEADER_LEN) as u64);

    // Compaction keeps every entry.
    let frames = replay.encode_frames().expect("live entries re-encode");
    assert_eq!(
        frames.len() as u64,
        replay.live_bytes(),
        "live bytes are exact"
    );
    let mut compacted = header(S::TAG).to_vec();
    compacted.extend_from_slice(&frames);
    let mut replay2 = Replay::<S>::default();
    let mut recs2 = Records::new(&compacted, HEADER_LEN);
    for r in &mut recs2 {
        replay2.apply(r);
    }
    assert_eq!(recs2.valid_len(), compacted.len());
    assert_eq!(replay2.skipped(), 0);
    assert_eq!(
        canonical(&replay),
        canonical(&replay2),
        "compaction keeps data"
    );
}
