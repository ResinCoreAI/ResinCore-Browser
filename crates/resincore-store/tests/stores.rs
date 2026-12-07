//! Behaviour of the typed stores of design §10 and the cache store of §11.3, each checked
//! across a reopen.

mod common;

use common::{TempDir, quiet};
use resincore_store::bookmarks::{BookmarkKind, ROOT};
use resincore_store::cache::{CacheMeta, CacheOptions, CacheStore};
use resincore_store::cookies::{CookieChange, SameSite, StoredCookie};
use resincore_store::downloads::{DownloadRecord, DownloadState};
use resincore_store::history::RETENTION_MS;
use resincore_store::hsts::HstsEntry;
use resincore_store::profile::Profile;
use resincore_store::session::{MAX_ENTRIES_PER_TAB, SessionEntry, SessionStub, TabSnapshot};
use resincore_store::settings::SettingValue;
use resincore_store::{LogOptions, StoreError};

#[test]
fn history_visits_titles_search_expiry() {
    let dir = TempDir::new("history");
    let p = Profile::new(dir.path(), quiet());
    {
        let (mut h, report) = p.history().unwrap();
        assert!(report.file.created);
        h.record_visit("https://example.com/", Some("Example"), 1_000)
            .unwrap();
        h.record_visit("https://example.com/", None, 2_000).unwrap();
        h.record_visit(
            "https://th.wikipedia.org/wiki/สยาม",
            Some("สยาม - วิกิพีเดีย"),
            1_500,
        )
        .unwrap();
        h.record_visit("https://old.test/", Some("Old"), 0).unwrap();
        assert!(
            h.set_title("https://example.com/", "Example Domain")
                .unwrap()
        );
        assert!(!h.set_title("https://missing.test/", "x").unwrap());
        let long = "ก".repeat(5000);
        h.record_visit("https://long.test/", Some(&long), 1_200)
            .unwrap();
        assert!(
            h.get("https://long.test/").unwrap().title.len() <= resincore_store::MAX_TITLE_BYTES
        );
        let huge_url = format!(
            "https://a.test/{}",
            "x".repeat(resincore_store::MAX_URL_BYTES)
        );
        assert!(matches!(
            h.record_visit(&huge_url, None, 1),
            Err(StoreError::ValueTooLarge(_))
        ));
    }
    let (mut h, report) = p.history().unwrap();
    assert_eq!(report.entries, 4);
    let e = h.get("https://example.com/").unwrap();
    assert_eq!((e.visit_count, e.last_visit_ms), (2, 2_000));
    assert_eq!(e.title, "Example Domain");
    let recent: Vec<String> = h.recent(2).into_iter().map(|e| e.url).collect();
    assert_eq!(
        recent,
        ["https://example.com/", "https://th.wikipedia.org/wiki/สยาม"]
    );
    let found = h.search("EXAMPLE", 10);
    assert_eq!(found.len(), 1);
    assert_eq!(h.search("วิกิ", 10).len(), 1);
    assert_eq!(h.search("", 10).len(), 4);

    // 90-day retention.
    let now = RETENTION_MS + 1_100;
    assert_eq!(h.expire(now).unwrap(), 1); // old.test (0) only
    assert!(h.get("https://old.test/").is_none());
    assert_eq!(h.remove_range(1_000, 1_600).unwrap(), 2);
    assert_eq!(h.len(), 1);
    h.clear().unwrap();
    assert!(h.is_empty());
    drop(h);
    let (h, _) = p.history().unwrap();
    assert!(h.is_empty());
}

fn cookie(name: &str, partition: &str, expires: Option<i64>) -> StoredCookie {
    StoredCookie {
        partition: partition.into(),
        name: name.into(),
        value: format!("v-{name}"),
        domain: "example.com".into(),
        path: "/".into(),
        host_only: false,
        secure: true,
        http_only: name == "sid",
        same_site: SameSite::Strict,
        creation_ms: 10,
        last_access_ms: 20,
        expires_ms: expires,
    }
}

#[test]
fn cookies_apply_load_expire() {
    let dir = TempDir::new("cookies");
    let p = Profile::new(dir.path(), quiet());
    {
        let (mut c, _) = p.cookies().unwrap();
        c.apply(&[
            CookieChange::Upsert(cookie("sid", "", Some(1_000))),
            CookieChange::Upsert(cookie("pref", "", None)),
            CookieChange::Upsert(cookie("sid", "https://news.test", Some(5_000))),
        ])
        .unwrap();
        // Replace, then remove one.
        let mut updated = cookie("pref", "", None);
        updated.value = "dark".into();
        c.apply(&[CookieChange::Upsert(updated)]).unwrap();
        // A cookie over 4 KiB refuses the whole batch.
        let mut big = cookie("big", "", None);
        big.value = "x".repeat(5000);
        assert!(
            c.apply(&[
                CookieChange::Remove(cookie("pref", "", None).key()),
                CookieChange::Upsert(big)
            ])
            .is_err()
        );
        assert_eq!(c.len(), 3);
    }
    let (mut c, _) = p.cookies().unwrap();
    let all = c.load_all();
    assert_eq!(all.len(), 3);
    let pref = c.get(&cookie("pref", "", None).key()).unwrap();
    assert_eq!(pref.value, "dark");
    let sid = c.get(&cookie("sid", "", None).key()).unwrap();
    assert!(sid.http_only && sid.secure && sid.same_site == SameSite::Strict);
    assert_eq!(c.expire(1_000).unwrap(), 1);
    assert_eq!(c.remove_session_cookies().unwrap(), 1);
    let left = c.load_all();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].partition, "https://news.test");
    assert_eq!(c.remove_created_between(0, 11).unwrap(), 1);
    assert!(c.is_empty());
}

#[test]
fn hsts_save_load_and_max_age_zero() {
    let dir = TempDir::new("hsts");
    let p = Profile::new(dir.path(), quiet());
    let entry = |host: &str, sub: bool, created: i64, expires: i64| HstsEntry {
        host: host.into(),
        include_subdomains: sub,
        expires_ms: expires,
        created_ms: created,
    };
    {
        let (mut h, _) = p.hsts().unwrap();
        h.save(&entry("example.com", true, 0, 1_000)).unwrap();
        h.save(&entry("a.test", false, 0, 50)).unwrap();
        h.save(&entry("b.test", false, 0, 2_000)).unwrap();
        // max-age=0 removes.
        h.save(&entry("b.test", false, 100, 100)).unwrap();
    }
    let (mut h, _) = p.hsts().unwrap();
    let live = h.load(60);
    assert_eq!(live.len(), 1);
    assert_eq!(live[0], entry("example.com", true, 0, 1_000));
    assert!(h.get("a.test").is_some());
    assert_eq!(h.expire(60).unwrap(), 1);
    assert_eq!(h.len(), 1);
}

fn sentry(i: i32) -> SessionEntry {
    SessionEntry {
        url: format!("https://example.com/{i}"),
        title: format!("หน้า {i}"),
        scroll_x: 0,
        scroll_y: i * 640,
        form_state: vec![i as u8; 3],
    }
}

#[test]
fn session_tabs_restore() {
    let dir = TempDir::new("session");
    let p = Profile::new(dir.path(), quiet());
    let t1 = TabSnapshot {
        id: 7,
        order: 1,
        pinned: false,
        current: 2,
        entries: (0..3).map(sentry).collect(),
    };
    let t2 = TabSnapshot {
        id: 3,
        order: 0,
        pinned: true,
        current: 0,
        entries: vec![sentry(10)],
    };
    {
        let (mut s, _) = p.session().unwrap();
        s.put_tab(&t1).unwrap();
        s.put_tab(&t2).unwrap();
        s.set_selected(Some(7)).unwrap();
        s.update_entry(7, 2, &sentry(99)).unwrap();
        assert!(matches!(
            s.update_entry(7, 3, &sentry(1)),
            Err(StoreError::NotFound)
        ));
        let too_many = TabSnapshot {
            id: 9,
            entries: (0..=MAX_ENTRIES_PER_TAB as i32).map(sentry).collect(),
            ..TabSnapshot::default()
        };
        assert!(s.put_tab(&too_many).is_err());
        // A full tab of 50 entries with long URLs and form states stays within the record cap.
        let full = TabSnapshot {
            id: 11,
            order: 5,
            pinned: false,
            current: 49,
            entries: (0..MAX_ENTRIES_PER_TAB as i32)
                .map(|i| SessionEntry {
                    url: format!("https://e.test/{}", "u".repeat(60_000)),
                    title: "t".repeat(4000),
                    scroll_x: i,
                    scroll_y: i,
                    form_state: vec![0xAB; 200_000],
                })
                .collect(),
        };
        s.put_tab(&full).unwrap();
        s.remove_tab(11).unwrap();
        p.write_session_stub(&SessionStub {
            tab_count: 2,
            selected_url: "https://example.com/2".into(),
            selected_title: "หน้า 2".into(),
        })
        .unwrap();
    }
    let stub = p.session_stub().unwrap().unwrap();
    assert_eq!(stub.tab_count, 2);
    assert_eq!(stub.selected_title, "หน้า 2");

    let (mut s, _) = p.session().unwrap();
    assert_eq!(s.selected(), Some(7));
    let tabs = s.tabs();
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[0], t2);
    let mut expect = t1.clone();
    expect.entries[2] = sentry(99);
    assert_eq!(tabs[1], expect);

    // Navigating back then to a new page drops the forward entries.
    let shrunk = TabSnapshot {
        current: 1,
        entries: vec![sentry(0), sentry(5)],
        ..t1
    };
    s.put_tab(&shrunk).unwrap();
    s.set_tab_state(3, 4, false, 0).unwrap();
    assert_eq!(s.prune().unwrap(), 0);
    drop(s);
    let (s, _) = p.session().unwrap();
    let tabs = s.tabs();
    assert_eq!(tabs[0], shrunk);
    assert_eq!((tabs[1].id, tabs[1].order, tabs[1].pinned), (3, 4, false));
}

#[test]
fn session_stub_damage_reads_as_none() {
    let dir = TempDir::new("stub");
    let p = Profile::new(dir.path(), quiet());
    assert_eq!(p.session_stub().unwrap(), None);
    p.write_session_stub(&SessionStub {
        tab_count: 1,
        selected_url: "x".repeat(10_000), // too long for the stub: stored empty
        selected_title: "t".into(),
    })
    .unwrap();
    let s = p.session_stub().unwrap().unwrap();
    assert_eq!(s.selected_url, "");
    let path = p.path(resincore_store::profile::SESSION_STUB_FILE);
    assert!(std::fs::metadata(&path).unwrap().len() <= 4096);
    let mut b = std::fs::read(&path).unwrap();
    let last = b.len() - 1;
    b[last] ^= 1;
    std::fs::write(&path, &b).unwrap();
    assert_eq!(p.session_stub().unwrap(), None);
}

#[test]
fn bookmarks_tree() {
    let dir = TempDir::new("bookmarks");
    let p = Profile::new(dir.path(), quiet());
    let (bar, news, a, b);
    {
        let (mut bm, _) = p.bookmarks().unwrap();
        bar = bm.add_folder(ROOT, None, "Bar", 1).unwrap();
        news = bm.add_folder(bar, None, "ข่าว", 2).unwrap();
        a = bm.add_url(news, None, "A", "https://a.test/", 3).unwrap();
        b = bm
            .add_url(news, Some(0), "B", "https://b.test/", 4)
            .unwrap();
        assert!(bm.add_url(a, None, "x", "https://x.test/", 5).is_err()); // not a folder
        // Cycles are refused.
        assert!(matches!(
            bm.move_to(bar, news, None),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            bm.move_to(bar, bar, None),
            Err(StoreError::Invalid(_))
        ));
    }
    let (mut bm, _) = p.bookmarks().unwrap();
    let kids: Vec<u64> = bm.children(news).iter().map(|x| x.id).collect();
    assert_eq!(kids, [b, a]);
    assert_eq!(
        bm.get(a).unwrap().kind,
        BookmarkKind::Url("https://a.test/".into())
    );
    bm.move_to(a, ROOT, Some(0)).unwrap();
    let root: Vec<u64> = bm.children(ROOT).iter().map(|x| x.id).collect();
    assert_eq!(root, [a, bar]);
    bm.set_title(a, "A2").unwrap();
    bm.set_url(a, "https://a2.test/").unwrap();
    assert!(bm.set_url(bar, "https://no.test/").is_err());
    assert_eq!(bm.find_url("https://a2.test/").len(), 1);
    // Ids keep growing after reopen.
    let c = bm.add_url(ROOT, None, "C", "https://c.test/", 6).unwrap();
    assert!(c > b);
    // Removing a folder removes its subtree.
    assert_eq!(bm.remove(bar).unwrap(), 3);
    assert_eq!(bm.len(), 2);

    // Depth cap.
    let mut parent = ROOT;
    let mut made = 0;
    while let Ok(id) = bm.add_folder(parent, None, "d", 7) {
        parent = id;
        made += 1;
        assert!(made <= resincore_store::bookmarks::MAX_DEPTH);
    }
    assert_eq!(made, resincore_store::bookmarks::MAX_DEPTH);
}

#[test]
fn downloads_list() {
    let dir = TempDir::new("downloads");
    let p = Profile::new(dir.path(), quiet());
    let rec = |url: &str, started: i64| DownloadRecord {
        id: 0,
        url: url.into(),
        target_path: "C:/Users/test/Downloads/file.part".into(),
        mime: "application/octet-stream".into(),
        state: DownloadState::InProgress,
        received_bytes: 0,
        total_bytes: None,
        started_ms: started,
        finished_ms: None,
    };
    let (one, two);
    {
        let (mut d, _) = p.downloads().unwrap();
        one = d.add(&rec("https://a.test/1", 1)).unwrap();
        two = d.add(&rec("https://a.test/2", 2)).unwrap();
        let mut r = d.get(one).unwrap();
        r.state = DownloadState::Complete;
        r.received_bytes = 99;
        r.finished_ms = Some(5);
        d.update(&r).unwrap();
    }
    let (mut d, _) = p.downloads().unwrap();
    let list = d.list();
    assert_eq!(list.iter().map(|r| r.id).collect::<Vec<_>>(), [two, one]);
    assert_eq!(d.mark_interrupted(10).unwrap(), 1);
    assert_eq!(d.get(two).unwrap().state, DownloadState::Interrupted);
    assert_eq!(d.get(one).unwrap().received_bytes, 99);
    assert_eq!(d.clear_finished().unwrap(), 2);
    assert!(d.list().is_empty());
}

#[test]
fn settings_values() {
    let dir = TempDir::new("settings");
    let p = Profile::new(dir.path(), quiet());
    {
        let (mut s, _) = p.settings().unwrap();
        s.set("homepage", SettingValue::Str("https://example.com/".into()))
            .unwrap();
        s.set("zoom", SettingValue::Int(125)).unwrap();
        s.set("https_first", SettingValue::Bool(true)).unwrap();
        s.set("blob", SettingValue::Bytes(vec![1, 2, 3])).unwrap();
        assert!(s.set("big", SettingValue::Bytes(vec![0; 70_000])).is_err());
        assert!(s.remove("blob").unwrap());
    }
    let (s, _) = p.settings().unwrap();
    assert_eq!(s.get_str("homepage"), Some("https://example.com/"));
    assert_eq!(s.get_int("zoom", 100), 125);
    assert!(s.get_bool("https_first", false));
    assert_eq!(s.get_int("missing", 100), 100);
    assert_eq!(s.entries().len(), 3);
}

fn meta(key: &str, t: i64) -> CacheMeta {
    CacheMeta {
        key: key.into(),
        status: 200,
        headers: vec![
            ("content-type".into(), "text/html".into()),
            ("etag".into(), "\"abc\"".into()),
        ],
        vary: vec![],
        request_time_ms: t,
        response_time_ms: t,
    }
}

#[test]
fn cache_insert_read_evict() {
    let dir = TempDir::new("cache");
    let opts = CacheOptions {
        log: quiet(),
        max_total_bytes: 1000,
        max_body_bytes: 600,
    };
    {
        let (mut c, _) = CacheStore::open(dir.path(), opts).unwrap();
        c.insert(meta("a", 1), &[b'a'; 400], 1).unwrap();
        c.insert(meta("b", 2), &[b'b'; 400], 2).unwrap();
        assert!(c.touch("a", 3).unwrap());
        // Over budget: the least recently used ("b") goes.
        c.insert(meta("c", 4), &[b'c'; 400], 4).unwrap();
        assert!(c.get("b").is_none());
        assert_eq!(c.total_bytes(), 800);
        assert!(matches!(
            c.insert(meta("d", 5), &[0; 700], 5),
            Err(StoreError::ValueTooLarge(_))
        ));
        // Replacing an entry replaces its body.
        c.insert(meta("a", 6), b"new body", 6).unwrap();
        assert_eq!(c.total_bytes(), 408);
    }
    let (mut c, _) = CacheStore::open(dir.path(), opts).unwrap();
    assert_eq!(c.total_bytes(), 408);
    assert_eq!(c.read_body("a").unwrap().unwrap(), b"new body");
    assert_eq!(c.get("a").unwrap().meta.headers[1].1, "\"abc\"");
    let mut m = meta("a", 7);
    m.headers.push(("age".into(), "0".into()));
    assert!(c.update_meta(m).unwrap());
    assert_eq!(c.get("a").unwrap().meta.headers.len(), 3);
    // Only the two live bodies are on disk.
    assert_eq!(c.gc().unwrap(), 0);
    assert_eq!(std::fs::read_dir(dir.join("bodies")).unwrap().count(), 2);

    // A damaged body reads as a miss and drops the entry.
    let body = std::fs::read_dir(dir.join("bodies"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| std::fs::read(p).unwrap() == [b'c'; 400])
        .unwrap();
    std::fs::write(&body, [b'x'; 400]).unwrap();
    assert_eq!(c.read_body("c").unwrap(), None);
    assert!(c.get("c").is_none());

    // A stray body (crash between body write and index record) is collected.
    std::fs::write(dir.join("bodies").join("00000000000000ff"), b"orphan").unwrap();
    std::fs::write(dir.join("bodies").join("00000000000000fe.tmp"), b"tmp").unwrap();
    std::fs::write(dir.join("bodies").join("keep-me.txt"), b"not ours").unwrap();
    assert_eq!(c.gc().unwrap(), 2);
    assert!(dir.join("bodies").join("keep-me.txt").exists());
    assert_eq!(c.remove_stored_between(0, 100).unwrap(), 1);
    c.clear().unwrap();
    assert!(c.is_empty());
    assert_eq!(c.total_bytes(), 0);
}

#[test]
fn default_sync_policy_compacts_and_reopens() {
    // The real (fsync) path, including the compaction rename, at least once.
    let dir = TempDir::new("synced");
    let p = Profile::new(dir.path(), LogOptions::default());
    {
        let (mut h, _) = p.history().unwrap();
        let title = "t".repeat(3000);
        for i in 0..800 {
            h.record_visit(&format!("https://k{}.test/", i % 10), Some(&title), i)
                .unwrap();
        }
        let s = h.stats();
        assert!(s.file_bytes < 2 << 20, "compaction kept the file small");
        h.sync().unwrap();
    }
    let (h, report) = p.history().unwrap();
    assert_eq!(h.len(), 10);
    assert_eq!(h.get("https://k3.test/").unwrap().visit_count, 80);
    assert_eq!(report.file.dropped_tail_bytes, 0);
}

#[test]
fn file_and_entry_caps() {
    use resincore_store::history::{HistorySchema, Visit};
    use resincore_store::settings::SettingsSchema;
    use resincore_store::table::{Op, Table};

    let dir = TempDir::new("caps");
    let path = dir.join("h.log");
    let opts = LogOptions {
        max_file_bytes: 64 * 1024,
        ..quiet()
    };
    let visit = |n: usize| Visit {
        title: "t".repeat(n),
        last_visit_ms: 1,
        visit_count: 1,
    };
    let (mut t, _) = Table::<HistorySchema>::open(&path, opts).unwrap();
    // Rewriting one key fills the file with garbage: at the cap the write compacts and
    // retries instead of failing.
    for _ in 0..100 {
        t.put("https://a.test/".into(), visit(1000)).unwrap();
    }
    assert!(t.compactions() > 0);
    assert!(t.stats().file_bytes <= 64 * 1024);
    // Distinct keys: once live data fills the cap, the write fails and changes nothing.
    let mut i = 0;
    let err = loop {
        match t.put(format!("https://k{i}.test/"), visit(1000)) {
            Ok(()) => i += 1,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, StoreError::Full), "{err:?}");
    let before = (t.len(), t.stats());
    assert!(t.put(format!("https://k{i}.test/"), visit(1000)).is_err());
    assert_eq!((t.len(), t.stats()), before);
    drop(t);
    let (mut t, report) = Table::<HistorySchema>::open(&path, opts).unwrap();
    assert_eq!(t.len(), before.0);
    assert_eq!(report.file.dropped_tail_bytes, 0);
    // A field over its cap is refused before anything is written.
    let len = t.stats().file_bytes;
    let long_url = format!("https://a.test/{}", "x".repeat(70_000));
    assert!(matches!(
        t.put(long_url, visit(0)),
        Err(StoreError::ValueTooLarge(_))
    ));
    assert_eq!(t.stats().file_bytes, len);

    // Entry cap: a batch that would pass it writes nothing.
    let spath = dir.join("s.log");
    let (mut s, _) = Table::<SettingsSchema>::open(&spath, quiet()).unwrap();
    let max = resincore_store::settings::MAX_ENTRIES;
    let ops = |range: std::ops::Range<usize>| {
        range
            .map(|i| Op::Put(format!("k{i}"), SettingValue::Int(i as i64)))
            .collect::<Vec<_>>()
    };
    assert!(matches!(
        s.write(ops(0..max + 1)),
        Err(StoreError::TooManyEntries)
    ));
    assert_eq!(
        s.stats().file_bytes,
        resincore_store::log::HEADER_LEN as u64
    );
    s.write(ops(0..max)).unwrap();
    assert!(matches!(
        s.put("one-more".into(), SettingValue::Bool(true)),
        Err(StoreError::TooManyEntries)
    ));
    // Replacing, and deleting to make room, still work at the cap.
    s.put("k0".into(), SettingValue::Bool(true)).unwrap();
    s.write(vec![
        Op::Delete("k1".into()),
        Op::Put("new".into(), SettingValue::Int(0)),
    ])
    .unwrap();
    assert_eq!(s.len(), max);
}
