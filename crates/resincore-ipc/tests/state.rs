//! The trusted-side state machines reject wrong orders, unowned ids, site-lock escapes and
//! quota overruns (design §12.3, §20.3 IP), and the handshake checks build ids (§12.2).

use resincore_ipc::codec::BoundedVec;
use resincore_ipc::fuzzing::{BUILD, SITE, prepared_net_channel, prepared_renderer_channel};
use resincore_ipc::net::{Credentials, Destination, NetError, NetMethod};
use resincore_ipc::renderer::{Bytes, FindOptions, ResourceError, ResponseMeta, TileUpdate};
use resincore_ipc::state::{BUILD_MISMATCH, MAX_PENDING_NAVIGATIONS, url_in_site};
use resincore_ipc::types::{CursorKind, Disposition, EditCommand, NavMethod, ResourceKind};
use resincore_ipc::{
    BadMessage, BodyId, BoundedString, BuildId, Channel, DecodeError, Frame, FromNet, FromRenderer,
    HandshakeError, IpcPoint, IpcRect, Loopback, NavId, NetChannelState, RendererChannelState,
    RendererId, RendererLimits, ReqId, SendRefused, ShmId, TileId, ToNet, ToRenderer,
    browser_handshake, encode_frame, renderer_handshake,
};

fn s<const N: usize>(x: &str) -> BoundedString<N> {
    BoundedString::new(x).expect("fits")
}

fn bv<T, const N: usize>(x: Vec<T>) -> BoundedVec<T, N> {
    BoundedVec::new(x).expect("fits")
}

fn hello(site: Option<&str>) -> ToRenderer {
    ToRenderer::Hello {
        build: BUILD,
        renderer: RendererId(1),
        site: site.map(s),
    }
}

fn navigate(nav: u32, url: &str, body: u32) -> ToRenderer {
    ToRenderer::Navigate {
        nav: NavId(nav),
        meta: ResponseMeta {
            status: 200,
            url: s(url),
            mime: s("text/html"),
            charset: None,
        },
        body: BodyId(body),
    }
}

fn commit(nav: u32, url: &str) -> FromRenderer {
    FromRenderer::DidCommitNavigation {
        nav: NavId(nav),
        url: s(url),
        title: BoundedString::default(),
    }
}

fn frame(tiles: &[(u32, i32, i32)]) -> FromRenderer {
    FromRenderer::Frame {
        tiles: bv(tiles
            .iter()
            .map(|&(t, x, y)| TileUpdate {
                tile: TileId(t),
                x,
                y,
            })
            .collect()),
        damage: IpcRect::default(),
        content: (100, 100),
        scroll: IpcPoint::default(),
    }
}

fn request(req: u32) -> FromRenderer {
    FromRenderer::RequestResource {
        req: ReqId(req),
        url: s("https://cdn.example.net/a.png"),
        kind: ResourceKind::Image,
    }
}

fn ready_channel() -> RendererChannelState {
    let mut st = RendererChannelState::new();
    assert_eq!(st.note_sent(&hello(Some(SITE))), Ok(()));
    assert_eq!(st.accept(&FromRenderer::Ready { build: BUILD }), Ok(()));
    st
}

#[test]
fn handshake_over_loopback() {
    let (a, b) = Loopback::pair();
    let renderer = std::thread::spawn(move || renderer_handshake(&mut Channel::new(b), BUILD));
    let mut st = RendererChannelState::new();
    let r = browser_handshake(&mut Channel::new(a), &mut st, &hello(Some(SITE)));
    assert_eq!(r, Ok(()));
    assert!(st.is_ready());
    assert_eq!(st.site(), Some(SITE));
    let info = renderer.join().expect("thread").expect("handshake");
    assert_eq!(info.renderer, RendererId(1));
    assert_eq!(info.site.as_ref().map(|s| s.as_str()), Some(SITE));
}

#[test]
fn handshake_build_mismatch_closes_both_sides() {
    let (a, b) = Loopback::pair();
    let other = BuildId([1; 32]);
    let renderer = std::thread::spawn(move || renderer_handshake(&mut Channel::new(b), other));
    let mut st = RendererChannelState::new();
    let r = browser_handshake(&mut Channel::new(a), &mut st, &hello(None));
    assert_eq!(r, Err(HandshakeError::BuildMismatch));
    assert!(!st.is_ready());
    assert_eq!(
        renderer.join().expect("thread"),
        Err(HandshakeError::BuildMismatch)
    );

    // The renderer refuses a first message that is not Hello.
    let (a, b) = Loopback::pair();
    let mut a = Channel::new(a);
    assert_eq!(a.send(&ToRenderer::Shutdown), Ok(()));
    assert_eq!(
        renderer_handshake(&mut Channel::new(b), BUILD),
        Err(HandshakeError::NotHello)
    );
    // The browser side refuses to start with anything but Hello.
    let mut st = RendererChannelState::new();
    assert_eq!(
        browser_handshake(&mut a, &mut st, &ToRenderer::Shutdown),
        Err(HandshakeError::NotHello)
    );
}

#[test]
fn messages_in_the_wrong_order_are_bad() {
    let mut st = RendererChannelState::new();
    // Nothing from the renderer before the browser's Hello, not even Ready.
    assert!(matches!(
        st.accept(&FromRenderer::Ready { build: BUILD }),
        Err(BadMessage::WrongState(_))
    ));
    let mut st = RendererChannelState::new();
    assert_eq!(st.note_sent(&hello(None)), Ok(()));
    // Only Ready before Ready.
    assert!(matches!(
        st.accept(&FromRenderer::CursorChanged(CursorKind::Text)),
        Err(BadMessage::WrongState(_))
    ));
    let mut st = RendererChannelState::new();
    assert_eq!(st.note_sent(&hello(None)), Ok(()));
    assert_eq!(
        st.accept(&FromRenderer::Ready {
            build: BuildId([0; 32])
        }),
        Err(BadMessage::WrongState(BUILD_MISMATCH))
    );
    let mut st = ready_channel();
    assert!(matches!(
        st.accept(&FromRenderer::Ready { build: BUILD }),
        Err(BadMessage::WrongState(_))
    ));
    // Title before any commit; find result before Find; selection without Copy.
    let mut st = ready_channel();
    assert!(matches!(
        st.accept(&FromRenderer::TitleChanged(s("x"))),
        Err(BadMessage::WrongState(_))
    ));
    assert!(matches!(
        st.accept(&FromRenderer::FindResult {
            matches: 0,
            current: 0
        }),
        Err(BadMessage::WrongState(_))
    ));
    let mut st = ready_channel();
    assert!(matches!(
        st.accept(&FromRenderer::SelectionText(Bytes::Inline(
            BoundedVec::default()
        ))),
        Err(BadMessage::WrongState(_))
    ));
}

#[test]
fn commits_follow_navigations() {
    let mut st = ready_channel();
    // A navigation the browser never sent.
    assert!(matches!(
        st.accept(&commit(1, "https://example.com/")),
        Err(BadMessage::WrongState(_))
    ));

    let mut st = ready_channel();
    assert_eq!(
        st.note_sent(&navigate(1, "https://example.com/a", 1)),
        Ok(())
    );
    assert_eq!(
        st.note_sent(&navigate(2, "https://example.com/b", 2)),
        Ok(())
    );
    // A URL inside the site but not the approved one.
    let mut bad = st.clone();
    assert!(matches!(
        bad.accept(&commit(1, "https://example.com/other")),
        Err(BadMessage::WrongState(_))
    ));
    // A URL outside the site lock.
    let mut bad = st.clone();
    assert_eq!(
        bad.accept(&commit(1, "https://evil.example/a")),
        Err(BadMessage::SiteLock)
    );
    // The in-flight older navigation may commit (fragment ignored), then the newer one.
    assert_eq!(st.accept(&commit(1, "https://example.com/a#top")), Ok(()));
    assert_eq!(st.accept(&FromRenderer::TitleChanged(s("t"))), Ok(()));
    let mut once = st.clone();
    assert_eq!(once.accept(&commit(2, "https://example.com/b")), Ok(()));
    // Each navigation commits once.
    assert!(matches!(
        once.accept(&commit(2, "https://example.com/b")),
        Err(BadMessage::WrongState(_))
    ));
    // Committing the newer one first makes the older one impossible.
    let mut st = ready_channel();
    assert_eq!(
        st.note_sent(&navigate(1, "https://example.com/a", 1)),
        Ok(())
    );
    assert_eq!(
        st.note_sent(&navigate(2, "https://example.com/b", 2)),
        Ok(())
    );
    assert_eq!(st.accept(&commit(2, "https://example.com/b")), Ok(()));
    assert!(matches!(
        st.accept(&commit(1, "https://example.com/a")),
        Err(BadMessage::WrongState(_))
    ));
}

#[test]
fn old_navigations_are_forgotten_beyond_the_limit() {
    let mut st = ready_channel();
    let n = MAX_PENDING_NAVIGATIONS as u32 + 1;
    for i in 0..n {
        assert_eq!(
            st.note_sent(&navigate(i, "https://example.com/", i)),
            Ok(())
        );
        assert_eq!(
            st.note_sent(&ToRenderer::BodyEnd { body: BodyId(i) }),
            Ok(())
        );
    }
    assert_eq!(st.check_invariants(), Ok(()));
    assert!(st.accept(&commit(0, "https://example.com/")).is_err());
    assert_eq!(st.accept(&commit(n - 1, "https://example.com/")), Ok(()));
}

#[test]
fn spare_renderer_locks_later() {
    let mut st = RendererChannelState::new();
    assert_eq!(st.note_sent(&hello(None)), Ok(()));
    assert_eq!(st.accept(&FromRenderer::Ready { build: BUILD }), Ok(()));
    assert_eq!(st.site(), None);
    assert_eq!(st.lock_to_site("https://example.org"), Ok(()));
    assert_eq!(st.lock_to_site("https://example.org"), Ok(()));
    assert!(st.lock_to_site("https://example.com").is_err());
    assert!(
        st.note_sent(&navigate(1, "https://example.com/", 1))
            .is_err()
    );
    assert_eq!(
        st.note_sent(&navigate(1, "https://a.example.org/", 1)),
        Ok(())
    );
}

#[test]
fn tiles_must_be_granted_and_released() {
    let mut st = ready_channel();
    let grant = |list: Vec<(u32, u32)>| {
        ToRenderer::GrantTiles(bv(list
            .into_iter()
            .map(|(t, m)| (TileId(t), ShmId(m)))
            .collect()))
    };
    assert_eq!(st.note_sent(&grant(vec![(0, 10), (1, 11)])), Ok(()));
    assert_eq!(st.tile_shm(TileId(1)), Some(ShmId(11)));
    // A tile never granted.
    let mut bad = st.clone();
    assert_eq!(
        bad.accept(&frame(&[(5, 0, 0)])),
        Err(BadMessage::NotOwned("tile"))
    );
    // The same tile twice in one frame.
    let mut bad = st.clone();
    assert!(matches!(
        bad.accept(&frame(&[(0, 0, 0), (0, 256, 0)])),
        Err(BadMessage::WrongState(_))
    ));
    // Off the 256 px grid.
    let mut bad = st.clone();
    assert!(matches!(
        bad.accept(&frame(&[(0, 10, 0)])),
        Err(BadMessage::WrongState(_))
    ));
    // Drawn, then drawn again before the browser released it.
    assert_eq!(st.accept(&frame(&[(0, 0, 0), (1, -256, 512)])), Ok(()));
    let mut bad = st.clone();
    assert!(matches!(
        bad.accept(&frame(&[(0, 0, 0)])),
        Err(BadMessage::WrongState(_))
    ));
    // Released: drawable again; the other one still is not.
    assert_eq!(
        st.note_sent(&ToRenderer::TilesReleased(bv(vec![TileId(0)]))),
        Ok(())
    );
    assert_eq!(st.accept(&frame(&[(0, 256, 0)])), Ok(()));
    assert!(st.accept(&frame(&[(1, 0, 0)])).is_err());

    // Browser-side mistakes are refused, not recorded.
    let mut st = ready_channel();
    assert_eq!(st.note_sent(&grant(vec![(0, 10)])), Ok(()));
    assert!(st.note_sent(&grant(vec![(0, 12)])).is_err());
    assert!(st.note_sent(&grant(vec![(2, 10)])).is_err());
    assert!(st.note_sent(&grant(vec![(3, 13), (3, 14)])).is_err());
    assert!(
        st.note_sent(&ToRenderer::TilesReleased(bv(vec![TileId(0)])))
            .is_err()
    );
    assert_eq!(st.granted_tiles(), 1);
    let max = resincore_ipc::renderer::MAX_TILES;
    let many: Vec<(u32, u32)> = (1..max as u32).map(|i| (i, 1000 + i)).collect();
    assert_eq!(st.note_sent(&grant(many)), Ok(()));
    assert!(st.note_sent(&grant(vec![(5000, 6000)])).is_err());
    assert_eq!(st.granted_tiles(), max);
}

#[test]
fn requests_are_unique_while_pending_and_bounded() {
    let mut st = RendererChannelState::with_limits(RendererLimits {
        max_pending_requests: 2,
        ..RendererLimits::default()
    });
    assert_eq!(st.note_sent(&hello(Some(SITE))), Ok(()));
    assert_eq!(st.accept(&FromRenderer::Ready { build: BUILD }), Ok(()));
    assert_eq!(st.accept(&request(1)), Ok(()));
    let mut bad = st.clone();
    assert!(matches!(
        bad.accept(&request(1)),
        Err(BadMessage::WrongState(_))
    ));
    assert_eq!(st.accept(&request(2)), Ok(()));
    let mut bad = st.clone();
    assert_eq!(
        bad.accept(&request(3)),
        Err(BadMessage::Quota("pending requests"))
    );
    // Answered: the id may be used again and the quota frees up.
    assert_eq!(
        st.note_sent(&ToRenderer::ResourceFailed {
            req: ReqId(1),
            error: ResourceError::Blocked
        }),
        Ok(())
    );
    assert!(!st.is_request_pending(ReqId(1)));
    assert_eq!(st.accept(&request(1)), Ok(()));
    // The browser cannot answer a request the renderer did not make.
    assert!(
        st.note_sent(&ToRenderer::ResourceFailed {
            req: ReqId(9),
            error: ResourceError::Network
        })
        .is_err()
    );
}

#[test]
fn selection_text_answers_copy_and_owns_its_region() {
    let mut st = prepared_renderer_channel(); // one Copy sent, tiles use regions 100-103
    let mut bad = st.clone();
    assert_eq!(
        bad.accept(&FromRenderer::SelectionText(Bytes::Shared {
            shm: ShmId(101),
            len: 10
        })),
        Err(BadMessage::NotOwned("shared region is a tile buffer"))
    );
    let mut bad = st.clone();
    assert_eq!(
        bad.accept(&FromRenderer::SelectionText(Bytes::Shared {
            shm: ShmId(7),
            len: (4 << 20) + 1
        })),
        Err(BadMessage::Quota("selection size"))
    );
    assert_eq!(
        st.accept(&FromRenderer::SelectionText(Bytes::Shared {
            shm: ShmId(7),
            len: 4 << 20
        })),
        Ok(())
    );
    // One answer per Copy/Cut.
    assert!(
        st.accept(&FromRenderer::SelectionText(Bytes::Inline(
            BoundedVec::default()
        )))
        .is_err()
    );
    let mut st = prepared_renderer_channel();
    assert_eq!(st.note_sent(&ToRenderer::Edit(EditCommand::Cut)), Ok(()));
    for _ in 0..2 {
        assert_eq!(
            st.accept(&FromRenderer::SelectionText(Bytes::Inline(
                BoundedVec::default()
            ))),
            Ok(())
        );
    }
}

#[test]
fn find_results_and_navigation_requests_are_checked() {
    let mut st = prepared_renderer_channel(); // Find sent
    assert!(matches!(
        st.clone().accept(&FromRenderer::FindResult {
            matches: 1,
            current: 2
        }),
        Err(BadMessage::WrongState(_))
    ));
    assert_eq!(
        st.accept(&FromRenderer::FindResult {
            matches: 2,
            current: 2
        }),
        Ok(())
    );
    let nav = |method, body| FromRenderer::RequestNavigation {
        url: s("https://anywhere.example/"),
        method,
        body,
        disposition: Disposition::NewTab,
        user_gesture: true,
    };
    assert!(
        st.clone()
            .accept(&nav(NavMethod::Get, Some(bv(vec![1]))))
            .is_err()
    );
    assert_eq!(st.accept(&nav(NavMethod::Get, None)), Ok(()));
    assert_eq!(
        st.accept(&nav(NavMethod::PostUrlEncoded, Some(bv(b"a=1".to_vec())))),
        Ok(())
    );
}

#[test]
fn message_rate_quota_per_window() {
    let mut st = RendererChannelState::with_limits(RendererLimits {
        max_messages_per_window: Some(3),
        ..RendererLimits::default()
    });
    assert_eq!(st.note_sent(&hello(None)), Ok(()));
    assert_eq!(st.accept(&FromRenderer::Ready { build: BUILD }), Ok(()));
    let cursor = FromRenderer::CursorChanged(CursorKind::Pointer);
    assert_eq!(st.accept(&cursor), Ok(()));
    assert_eq!(st.accept(&cursor), Ok(()));
    let mut bad = st.clone();
    assert_eq!(bad.accept(&cursor), Err(BadMessage::Quota("message rate")));
    st.begin_window();
    assert_eq!(st.accept(&cursor), Ok(()));
}

#[test]
fn browser_side_send_rules() {
    let mut st = RendererChannelState::new();
    assert_eq!(
        st.note_sent(&ToRenderer::Shutdown),
        Err(SendRefused("message before Hello"))
    );
    assert_eq!(st.note_sent(&hello(Some(SITE))), Ok(()));
    assert!(st.note_sent(&hello(Some(SITE))).is_err());
    assert!(
        st.note_sent(&ToRenderer::BodyChunk {
            body: BodyId(4),
            bytes: Bytes::Inline(BoundedVec::default())
        })
        .is_err()
    );
    assert!(
        st.note_sent(&navigate(1, "https://evil.example/", 1))
            .is_err()
    );
    assert_eq!(
        st.note_sent(&navigate(1, "https://example.com/", 1)),
        Ok(())
    );
    assert!(
        st.note_sent(&navigate(1, "https://example.com/", 2))
            .is_err()
    );
    assert!(
        st.note_sent(&navigate(2, "https://example.com/", 1))
            .is_err()
    );
    assert_eq!(
        st.note_sent(&ToRenderer::BodyEnd { body: BodyId(1) }),
        Ok(())
    );
    assert!(
        st.note_sent(&ToRenderer::BodyEnd { body: BodyId(1) })
            .is_err()
    );
    assert_eq!(
        st.note_sent(&ToRenderer::Find {
            text: BoundedString::default(),
            options: FindOptions::default()
        }),
        Ok(())
    );
    assert_eq!(st.note_sent(&ToRenderer::Shutdown), Ok(()));
    assert!(st.note_sent(&ToRenderer::Shutdown).is_err());
}

#[test]
fn undecodable_frames_are_bad_messages() {
    let mut st = ready_channel();
    let frame = Frame {
        interface: resincore_ipc::Interface::Renderer,
        message: 7,
        payload: vec![200],
    };
    assert_eq!(
        st.accept_frame(&frame),
        Err(BadMessage::Decode(DecodeError::BadTag(200)))
    );
    assert_eq!(
        st.accept_wire(&[1, 0, 0]),
        Err(BadMessage::Decode(DecodeError::Truncated))
    );
    let mut wire = Vec::new();
    assert_eq!(
        encode_frame(&FromRenderer::CursorChanged(CursorKind::Text), &mut wire),
        Ok(())
    );
    assert_eq!(
        st.accept_wire(&wire),
        Ok(FromRenderer::CursorChanged(CursorKind::Text))
    );
    // A frame of the network interface on a renderer channel.
    let mut wire = Vec::new();
    assert_eq!(encode_frame(&ToNet::Cancel(ReqId(1)), &mut wire), Ok(()));
    assert_eq!(
        st.accept_wire(&wire),
        Err(BadMessage::Decode(DecodeError::BadTag(2)))
    );
}

#[test]
fn site_matching_fails_closed() {
    let site = "https://example.com";
    for ok in [
        "https://example.com",
        "https://example.com/",
        "https://EXAMPLE.com/path?q#f",
        "HTTPS://www.example.com:8443/x",
        "https://a.b.example.com",
        "https://example.com?x",
        "https://example.com#x",
    ] {
        assert!(url_in_site(ok, site), "{ok}");
    }
    for bad in [
        "http://example.com/",
        "https://notexample.com/",
        "https://example.com.evil.net/",
        "https://evil.net/example.com",
        "https://example.com@evil.net/",
        "https://evil.net\\@example.com/",
        "https://evil.net\\.example.com/",
        "https://exa%6Dple.com/",
        "https://example.com:x/",
        "https://example.com:/",
        "https:///example.com/",
        "https:/example.com/",
        "https://exa mple.com/",
        "https://exa\tmple.com/",
        "https://example.com/\n",
        "https://ex\u{e4}mple.com/",
        "https://.example.com/",
        "example.com",
        "",
        "https://",
    ] {
        assert!(!url_in_site(bad, site), "{bad:?}");
    }
    assert!(!url_in_site("https://.example.com/", site));
    assert!(url_in_site("file:///C:/page.html", "file://"));
    assert!(!url_in_site("file://host/page.html", "file://"));
    assert!(url_in_site("http://[::1]:8080/", "http://[::1]"));
    assert!(!url_in_site("http://a.[::1]/", "http://[::1]"));
    assert!(!url_in_site("https://example.com/", "garbage"));
}

fn fetch(req: u32, destination: Destination) -> ToNet {
    ToNet::Fetch {
        req: ReqId(req),
        url: s("https://example.com/"),
        method: NetMethod::Get,
        headers: BoundedVec::default(),
        body: None,
        destination,
        top_level_site: s(SITE),
        initiator_site: None,
        credentials: Credentials::Omit,
    }
}

fn response(req: u32, body: u32) -> FromNet {
    FromNet::Response {
        req: ReqId(req),
        url: s("https://example.com/"),
        status: 200,
        headers: BoundedVec::default(),
        body: BodyId(body),
        orb_blocked: false,
    }
}

fn chunk(body: u32) -> FromNet {
    FromNet::BodyChunk {
        body: BodyId(body),
        bytes: Bytes::Inline(bv(vec![1, 2])),
    }
}

#[test]
fn net_channel_checks_ownership_and_order() {
    let mut st = NetChannelState::new();
    // Nothing for a fetch the browser did not start.
    assert_eq!(
        st.accept(&response(1, 1)),
        Err(BadMessage::NotOwned("request"))
    );
    assert_eq!(st.accept(&chunk(1)), Err(BadMessage::NotOwned("body")));
    assert_eq!(st.note_sent(&fetch(1, Destination::Document)), Ok(()));
    assert!(st.note_sent(&fetch(1, Destination::Document)).is_err());
    assert_eq!(st.note_sent(&fetch(2, Destination::Image)), Ok(()));
    // Status range; body ids unique among open bodies; one response per fetch.
    let mut bad = st.clone();
    assert!(
        bad.accept(&FromNet::Response {
            req: ReqId(1),
            url: s("https://example.com/"),
            status: 42,
            headers: BoundedVec::default(),
            body: BodyId(1),
            orb_blocked: false,
        })
        .is_err()
    );
    assert_eq!(st.accept(&response(1, 7)), Ok(()));
    assert!(st.clone().accept(&response(1, 8)).is_err());
    assert!(st.clone().accept(&response(2, 7)).is_err());
    assert_eq!(st.body_request(BodyId(7)), Some(ReqId(1)));
    assert_eq!(st.accept(&chunk(7)), Ok(()));
    assert_eq!(
        st.clone().accept(&FromNet::BodyChunk {
            body: BodyId(7),
            bytes: Bytes::Shared {
                shm: ShmId(1),
                len: u32::MAX
            }
        }),
        Err(BadMessage::Quota("shared chunk size"))
    );
    assert_eq!(st.accept(&FromNet::BodyEnd { body: BodyId(7) }), Ok(()));
    assert!(!st.is_pending(ReqId(1)));
    assert!(st.accept(&chunk(7)).is_err());
    // Progress only for downloads.
    assert!(matches!(
        st.clone().accept(&FromNet::DownloadProgress {
            req: ReqId(2),
            received: 1,
            total: None
        }),
        Err(BadMessage::WrongState(_))
    ));
    // Failed ends the fetch and its body.
    assert_eq!(st.accept(&response(2, 9)), Ok(()));
    assert_eq!(
        st.accept(&FromNet::Failed {
            req: ReqId(2),
            error: NetError::Protocol
        }),
        Ok(())
    );
    assert!(st.accept(&chunk(9)).is_err());
    assert!(
        st.accept(&FromNet::Failed {
            req: ReqId(2),
            error: NetError::Protocol
        })
        .is_err()
    );
    assert_eq!(st.check_invariants(), Ok(()));
}

#[test]
fn net_downloads_and_cancel() {
    let mut st = prepared_net_channel(); // 2 is a download
    let progress = |received, total| FromNet::DownloadProgress {
        req: ReqId(2),
        received,
        total,
    };
    assert_eq!(st.accept(&progress(5, Some(10))), Ok(()));
    assert!(st.clone().accept(&progress(4, Some(10))).is_err());
    assert!(st.clone().accept(&progress(11, Some(10))).is_err());
    assert_eq!(st.accept(&progress(10, None)), Ok(()));
    // Messages already in flight after Cancel are still accepted until the terminal one.
    assert_eq!(st.note_sent(&ToNet::Cancel(ReqId(3))), Ok(()));
    assert!(st.is_cancelled(ReqId(3)));
    assert_eq!(st.accept(&response(3, 30)), Ok(()));
    assert_eq!(
        st.accept(&FromNet::Failed {
            req: ReqId(3),
            error: NetError::Cancelled
        }),
        Ok(())
    );
    assert_eq!(st.note_sent(&ToNet::Cancel(ReqId(3))), Ok(()));
    assert!(!st.is_pending(ReqId(3)));
    // Through frames: a garbage payload is a decode error.
    let f = Frame {
        interface: resincore_ipc::Interface::Net,
        message: 2,
        payload: vec![1],
    };
    assert_eq!(
        st.accept_frame(&f),
        Err(BadMessage::Decode(DecodeError::Truncated))
    );
}

#[test]
fn site_cookies_come_before_the_response_of_a_document() {
    let cookies = |req: u32| FromNet::SiteCookies {
        req: ReqId(req),
        has_cookies: true,
    };
    let mut st = NetChannelState::new();
    assert_eq!(st.accept(&cookies(1)), Err(BadMessage::NotOwned("request")));
    st.note_sent(&fetch(1, Destination::Document)).unwrap();
    st.note_sent(&fetch(2, Destination::Image)).unwrap();
    assert_eq!(st.accept(&cookies(1)), Ok(()));
    assert!(st.accept(&cookies(2)).is_err(), "not a document");
    st.accept(&response(1, 1)).unwrap();
    assert!(st.accept(&cookies(1)).is_err(), "after the response");
}
