//! Runs the body of the fuzz target `store_records` over a small corpus generated here: real
//! files of every table written by the stores, their truncations and bit flips, edge cases,
//! and random bytes in both of the target's modes.

mod common;

use common::{Rng, TempDir, quiet};
use resincore_store::fuzzing::store_records;
use resincore_store::log::{HEADER_LEN, Records, encode_frame};
use resincore_store::profile::Profile;
use resincore_store::session::{SessionEntry, SessionStub, TabSnapshot};

fn table_files() -> Vec<Vec<u8>> {
    let dir = TempDir::new("corpus");
    let p = Profile::new(dir.path(), quiet());
    {
        let (mut h, _) = p.history().unwrap();
        h.record_visit("https://example.com/", Some("Example"), 1)
            .unwrap();
        h.record_visit("https://example.com/", None, 2).unwrap();
        h.record_visit("https://ไทย.example/", Some("ไทย"), 3)
            .unwrap();
        h.remove("https://ไทย.example/").unwrap();

        let (mut c, _) = p.cookies().unwrap();
        let cookie = resincore_store::cookies::StoredCookie {
            partition: String::new(),
            name: "sid".into(),
            value: "abc".into(),
            domain: "example.com".into(),
            path: "/".into(),
            host_only: true,
            secure: true,
            http_only: true,
            same_site: resincore_store::cookies::SameSite::Lax,
            creation_ms: 1,
            last_access_ms: 2,
            expires_ms: Some(3),
        };
        c.apply(&[
            resincore_store::cookies::CookieChange::Upsert(cookie.clone()),
            resincore_store::cookies::CookieChange::Remove(cookie.key()),
        ])
        .unwrap();
        c.apply(&[resincore_store::cookies::CookieChange::Upsert(cookie)])
            .unwrap();

        let (mut hs, _) = p.hsts().unwrap();
        hs.save(&resincore_store::hsts::HstsEntry {
            host: "example.com".into(),
            include_subdomains: true,
            expires_ms: 100,
            created_ms: 1,
        })
        .unwrap();

        let (mut s, _) = p.session().unwrap();
        s.put_tab(&TabSnapshot {
            id: 1,
            order: 0,
            pinned: false,
            current: 0,
            entries: vec![SessionEntry {
                url: "https://example.com/".into(),
                title: "t".into(),
                scroll_x: 0,
                scroll_y: 640,
                form_state: vec![1, 2, 3],
            }],
        })
        .unwrap();
        s.set_selected(Some(1)).unwrap();
        p.write_session_stub(&SessionStub {
            tab_count: 1,
            selected_url: "https://example.com/".into(),
            selected_title: "t".into(),
        })
        .unwrap();

        let (mut b, _) = p.bookmarks().unwrap();
        let f = b.add_folder(0, None, "Folder", 1).unwrap();
        b.add_url(f, None, "Link", "https://example.com/", 2)
            .unwrap();

        let (mut d, _) = p.downloads().unwrap();
        d.add(&resincore_store::downloads::DownloadRecord {
            id: 0,
            url: "https://example.com/f.zip".into(),
            target_path: "C:/Users/x/Downloads/f.zip".into(),
            mime: "application/zip".into(),
            state: resincore_store::downloads::DownloadState::InProgress,
            received_bytes: 10,
            total_bytes: Some(100),
            started_ms: 1,
            finished_ms: None,
        })
        .unwrap();

        let (mut st, _) = p.settings().unwrap();
        st.set(
            "homepage",
            resincore_store::settings::SettingValue::Str("about:blank".into()),
        )
        .unwrap();
        st.set("zoom", resincore_store::settings::SettingValue::Int(110))
            .unwrap();

        let (mut cache, _) = resincore_store::cache::CacheStore::open(
            &dir.join("cache"),
            resincore_store::cache::CacheOptions {
                log: quiet(),
                ..Default::default()
            },
        )
        .unwrap();
        cache
            .insert(
                resincore_store::cache::CacheMeta {
                    key: "https://example.com|GET|https://example.com/a.css".into(),
                    status: 200,
                    headers: vec![("content-type".into(), "text/css".into())],
                    vary: vec![("accept-encoding".into(), "gzip".into())],
                    request_time_ms: 1,
                    response_time_ms: 2,
                },
                b"body{}",
                3,
            )
            .unwrap();
    }
    let mut files = Vec::new();
    for name in [
        "history.log",
        "cookies.log",
        "hsts.log",
        "session.log",
        "session-stub.bin",
        "bookmarks.log",
        "downloads.log",
        "settings.log",
        "cache/index.log",
    ] {
        files.push(std::fs::read(dir.path().join(name)).unwrap());
    }
    files
}

#[test]
fn fuzz_body_over_corpus() {
    let mut corpus: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0],
        vec![0u8; 64],
        vec![0xFF; 64],
        b"PTNSTORE".to_vec(),
    ];
    let files = table_files();
    let mut rng = Rng::new(1);
    for f in &files {
        corpus.push(f.clone());
        for cut in (0..f.len()).step_by(7) {
            corpus.push(f[..cut].to_vec());
        }
        for _ in 0..40 {
            let mut m = f.clone();
            let i = rng.below(m.len() as u64) as usize;
            m[i] ^= 1 << rng.below(8);
            corpus.push(m);
        }
        // The record part after a selector byte (the target's second mode).
        for sel in 0..8u8 {
            let mut m = vec![sel];
            m.extend_from_slice(f.get(HEADER_LEN..).unwrap_or(&[]));
            corpus.push(m);
        }
    }
    // Third mode: real payloads (and payloads with one bit flipped) as `kind | len | payload`
    // chunks, which the target frames with correct checksums so they reach the decoders.
    // Selector = the target's table index; the stub file has none.
    let selectors = [
        Some(0u8),
        Some(1),
        Some(2),
        Some(3),
        None,
        Some(4),
        Some(5),
        Some(6),
        Some(7),
    ];
    let mut reached = 0;
    for (f, sel) in files.iter().zip(selectors) {
        let Some(sel) = sel else { continue };
        let recs: Vec<(u8, Vec<u8>)> = Records::new(f, HEADER_LEN)
            .map(|r| (r.kind, r.payload.to_vec()))
            .collect();
        assert!(!recs.is_empty());
        let chunks = |recs: &[(u8, Vec<u8>)]| {
            let mut m = vec![sel];
            for (k, p) in recs {
                m.push(*k);
                m.extend_from_slice(&(p.len() as u16).to_le_bytes());
                m.extend_from_slice(p);
            }
            m
        };
        corpus.push(chunks(&recs));
        for (ri, (_, p)) in recs.iter().enumerate() {
            for bit in 0..(p.len() * 8).min(400) {
                let mut flipped = recs.clone();
                flipped[ri].1[bit / 8] ^= 1 << (bit % 8);
                corpus.push(chunks(&flipped));
                reached += 1;
            }
        }
    }
    assert!(reached > 1000);
    // Hand-made frames: valid CRC with payloads that do not decode, unknown kinds, huge counts.
    for sel in 0..8u8 {
        let mut m = vec![sel];
        encode_frame(&mut m, 1, &[0xFF; 20]).unwrap();
        encode_frame(&mut m, 2, &[]).unwrap();
        encode_frame(&mut m, 77, b"future kind").unwrap();
        encode_frame(&mut m, 1, &[4, 0, 0, 0, b'a', b'b', b'c', b'd', 0, 0, 0, 0]).unwrap();
        corpus.push(m);
    }
    for _ in 0..200 {
        let n = rng.below(600) as usize;
        corpus.push(rng.bytes(n));
    }
    for input in &corpus {
        store_records(input);
    }
    println!("store_records: {} inputs", corpus.len());
}
