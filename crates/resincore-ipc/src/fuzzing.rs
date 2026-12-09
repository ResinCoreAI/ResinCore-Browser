//! Bodies of the `ipc_renderer` and `ipc_net` fuzz targets (phase-3 design §18), and sample
//! messages of every variant. They live in the crate so that ordinary tests run the same code
//! over a corpus; not part of the stable API.
//!
//! Input format of both targets: the first byte selects the mode. `0xFF`: the rest is one
//! wire frame, parsed and decoded as every message type of its interface. Otherwise bit 0
//! starts from a channel that already finished the handshake and holds tiles, a navigation and
//! pending requests (bit 0 clear: a fresh channel), and the rest is a sequence of segments
//! `kind: u8 | id: u16 | len: u16 | payload`. Even `kind`: a message from the untrusted side
//! (decoded, then accepted by the channel state; bit 1 sends it as a whole frame through
//! `accept_wire`/`accept_frame`); odd `kind`: a message from the browser (decoded, then
//! recorded with `note_sent`).
//!
//! Invariants checked on every step: no panic; every decoded message re-encodes to exactly the
//! input bytes (the encoding is canonical) and survives a frame round trip; the channel state's
//! own invariants hold whatever was accepted or refused.

use crate::codec::{BoundedString, BoundedVec};
use crate::net::{Credentials, DataKind, Destination, FromNet, Header, NetError, NetMethod, ToNet};
use crate::renderer::{
    Bytes, FetchMode, FindOptions, FromRenderer, ResourceError, ResponseMeta, SandboxReport,
    StorageEdit, TileUpdate, ToRenderer,
};
use crate::state::{NetChannelState, RendererChannelState};
use crate::transport::{Frame, FrameRef, Interface, Message, decode_frame, encode_frame};
use crate::types::{
    BodyId, BuildId, CursorKind, Disposition, EditCommand, InputEvent, IpcPoint, IpcRect, Key,
    Lifecycle, Modifiers, MouseButton, NamedKey, NavId, NavMethod, RendererId, ReqId, ResourceKind,
    ShmId, TileId, WheelMode,
};

/// Most segments one input is allowed to drive (bounds the run time).
pub const MAX_SEGMENTS: usize = 512;

/// Mode byte: the rest of the input is one wire frame.
pub const MODE_WIRE: u8 = 0xFF;

/// Build id used by the prepared channels.
pub const BUILD: BuildId = BuildId([0x5A; 32]);

/// Site of the prepared renderer channel.
pub const SITE: &str = "https://example.com";

fn s<const N: usize>(x: &str) -> BoundedString<N> {
    BoundedString::truncated(x)
}

fn bv<T, const N: usize>(x: Vec<T>) -> BoundedVec<T, N> {
    BoundedVec::new(x).unwrap_or_default()
}

fn meta(url: &str) -> ResponseMeta {
    ResponseMeta {
        status: 200,
        url: s(url),
        mime: s("text/html"),
        charset: Some(s("windows-874")),
    }
}

/// Every [`InputEvent`] variant, with every nested enum variant somewhere.
pub fn sample_input_events() -> Vec<InputEvent> {
    let pos = IpcPoint { x: -64, y: 1280 };
    let mods = Modifiers(Modifiers::SHIFT | Modifiers::META);
    let mut v = vec![
        InputEvent::PointerMove {
            pos,
            buttons: 0b1_0101,
            mods,
        },
        InputEvent::Wheel {
            pos,
            delta_x: -3,
            delta_y: i32::MAX,
            mode: WheelMode::Pixel,
            mods: Modifiers(0),
        },
        InputEvent::Wheel {
            pos,
            delta_x: 0,
            delta_y: -64,
            mode: WheelMode::Line,
            mods,
        },
        InputEvent::KeyDown {
            key: Key::Character(s("ก")),
            repeat: true,
            mods,
        },
        InputEvent::KeyUp {
            key: Key::Unidentified,
            mods,
        },
        InputEvent::Text(s("สวัสดี")),
        InputEvent::FocusIn,
        InputEvent::FocusOut,
    ];
    for (i, button) in [
        MouseButton::Primary,
        MouseButton::Middle,
        MouseButton::Secondary,
        MouseButton::Back,
        MouseButton::Forward,
    ]
    .into_iter()
    .enumerate()
    {
        v.push(InputEvent::PointerDown {
            pos,
            button,
            click_count: i as u8 + 1,
            mods,
        });
        v.push(InputEvent::PointerUp { pos, button, mods });
    }
    let named = [
        NamedKey::Enter,
        NamedKey::Tab,
        NamedKey::Space,
        NamedKey::Backspace,
        NamedKey::Delete,
        NamedKey::Escape,
        NamedKey::ArrowLeft,
        NamedKey::ArrowRight,
        NamedKey::ArrowUp,
        NamedKey::ArrowDown,
        NamedKey::Home,
        NamedKey::End,
        NamedKey::PageUp,
        NamedKey::PageDown,
        NamedKey::Insert,
        NamedKey::ContextMenu,
        NamedKey::F(1),
        NamedKey::F(NamedKey::MAX_F),
    ];
    for k in named {
        v.push(InputEvent::KeyDown {
            key: Key::Named(k),
            repeat: false,
            mods: Modifiers(Modifiers::ALL),
        });
    }
    v
}

/// Every [`ToRenderer`] variant (and every nested variant) at least once.
pub fn sample_to_renderer() -> Vec<ToRenderer> {
    let mut v = vec![
        ToRenderer::Hello {
            build: BUILD,
            renderer: RendererId(3),
            site: Some(s(SITE)),
        },
        ToRenderer::Hello {
            build: BuildId([0; 32]),
            renderer: RendererId(u32::MAX),
            site: None,
        },
        ToRenderer::GrantTiles(bv(vec![(TileId(7), ShmId(70)), (TileId(8), ShmId(80))])),
        ToRenderer::GrantTiles(BoundedVec::default()),
        ToRenderer::TilesReleased(bv(vec![TileId(0)])),
        ToRenderer::Navigate {
            nav: NavId(9),
            meta: meta("https://example.com/next"),
            body: BodyId(9),
        },
        ToRenderer::Navigate {
            nav: NavId(10),
            meta: ResponseMeta {
                status: 404,
                url: s("https://www.example.com/missing#frag"),
                mime: s("text/plain"),
                charset: None,
            },
            body: BodyId(10),
        },
        ToRenderer::BodyChunk {
            body: BodyId(1),
            bytes: Bytes::Inline(bv(b"<p>hello</p>".to_vec())),
        },
        ToRenderer::BodyChunk {
            body: BodyId(1),
            bytes: Bytes::Shared {
                shm: ShmId(5),
                len: 1 << 20,
            },
        },
        ToRenderer::BodyEnd { body: BodyId(1) },
        ToRenderer::ResourceData {
            req: ReqId(1),
            meta: meta("https://cdn.example.net/a.css"),
            bytes: Bytes::Inline(BoundedVec::default()),
        },
        ToRenderer::Resize {
            width: 1280,
            height: 800,
            scale_64: 96,
        },
        ToRenderer::ScrollTo(IpcPoint { x: 0, y: 64 * 900 }),
        ToRenderer::Find {
            text: s("ค้นหา"),
            options: FindOptions {
                backwards: true,
                match_case: false,
            },
        },
        ToRenderer::Find {
            text: BoundedString::default(),
            options: FindOptions::default(),
        },
        ToRenderer::ImeSetComposition {
            text: s("にほん"),
            cursor: Some((0, 3)),
        },
        ToRenderer::ImeSetComposition {
            text: BoundedString::default(),
            cursor: None,
        },
        ToRenderer::ImeCommit(s("日本")),
        ToRenderer::Shutdown,
        ToRenderer::BeginFrame { time_ms: 0 },
        ToRenderer::BeginFrame { time_ms: u64::MAX },
        ToRenderer::Wake,
        ToRenderer::FetchHead {
            req: ReqId(9),
            status: 200,
            status_text: s("OK"),
            headers: bv(vec![(s("content-type"), s("application/json"))]),
            redirected: true,
            opaque: false,
        },
        ToRenderer::Cookies(s("a=1; b=2")),
        ToRenderer::Storage {
            session: false,
            items: Bytes::Inline(bv(crate::renderer::encode_storage(&[(
                "k".to_owned(),
                "v".to_owned(),
            )]))),
        },
        ToRenderer::HistoryLength(3),
        ToRenderer::ColorScheme { dark: true },
        ToRenderer::ColorScheme { dark: false },
        ToRenderer::ContentSecurityPolicy(BoundedString::truncated(
            "default-src 'self'; script-src 'nonce-abc'",
        )),
    ];
    for error in [
        ResourceError::Network,
        ResourceError::Blocked,
        ResourceError::TooLarge,
        ResourceError::Cancelled,
    ] {
        v.push(ToRenderer::ResourceFailed {
            req: ReqId(2),
            error,
        });
    }
    for l in [Lifecycle::Active, Lifecycle::Background, Lifecycle::Frozen] {
        v.push(ToRenderer::SetLifecycle(l));
    }
    for c in [
        EditCommand::Copy,
        EditCommand::Cut,
        EditCommand::SelectAll,
        EditCommand::Paste(s("วาง\ntext")),
        EditCommand::Undo,
        EditCommand::Redo,
    ] {
        v.push(ToRenderer::Edit(c));
    }
    v.extend(sample_input_events().into_iter().map(ToRenderer::Input));
    v
}

/// Every [`FromRenderer`] variant (and every nested variant) at least once.
pub fn sample_from_renderer() -> Vec<FromRenderer> {
    let mut v = vec![
        FromRenderer::Ready { build: BUILD },
        FromRenderer::DidCommitNavigation {
            nav: NavId(1),
            url: s("https://example.com/"),
            title: s("หน้าแรก"),
        },
        FromRenderer::TitleChanged(s("Title")),
        FromRenderer::Frame {
            tiles: bv(vec![
                TileUpdate {
                    tile: TileId(0),
                    x: 0,
                    y: 256,
                },
                TileUpdate {
                    tile: TileId(1),
                    x: -256,
                    y: 0,
                },
            ]),
            damage: IpcRect {
                x: 0,
                y: 0,
                width: 1280 * 64,
                height: 800 * 64,
            },
            content: (1280, 4000),
            scroll: IpcPoint { x: 0, y: 64 },
        },
        FromRenderer::Frame {
            tiles: BoundedVec::default(),
            damage: IpcRect::default(),
            content: (0, 0),
            scroll: IpcPoint::default(),
        },
        FromRenderer::RequestNavigation {
            url: s("https://other.example/"),
            method: NavMethod::Get,
            body: None,
            disposition: Disposition::CurrentTab,
            user_gesture: true,
        },
        FromRenderer::RequestNavigation {
            url: s("https://example.com/form"),
            method: NavMethod::PostUrlEncoded,
            body: Some(bv(b"q=%E0%B8%81".to_vec())),
            disposition: Disposition::NewTab,
            user_gesture: false,
        },
        FromRenderer::RequestNavigation {
            url: s("https://example.com/file.zip"),
            method: NavMethod::Get,
            body: None,
            disposition: Disposition::Download,
            user_gesture: true,
        },
        FromRenderer::SelectionText(Bytes::Inline(bv("ข้อความ".as_bytes().to_vec()))),
        FromRenderer::SelectionText(Bytes::Shared {
            shm: ShmId(9),
            len: 100_000,
        }),
        FromRenderer::FindResult {
            matches: 3,
            current: 1,
        },
        FromRenderer::ImeCaret(Some(IpcRect {
            x: 10,
            y: 20,
            width: 1,
            height: 16 * 64,
        })),
        FromRenderer::ImeCaret(None),
        FromRenderer::FormState(bv(vec![1, 2, 3])),
        FromRenderer::SandboxStatus(SandboxReport::Full),
        FromRenderer::SandboxStatus(SandboxReport::Reduced(s("win32k"))),
        FromRenderer::SandboxStatus(SandboxReport::None),
        FromRenderer::Animating(true),
        FromRenderer::Animating(false),
        FromRenderer::WakeAfter(Some(0)),
        FromRenderer::WakeAfter(Some(u32::MAX)),
        FromRenderer::WakeAfter(None),
        FromRenderer::AbortFetch(ReqId(40)),
        FromRenderer::SetCookie(s("a=1; Path=/")),
        FromRenderer::StorageChanged {
            session: true,
            edit: StorageEdit::Set {
                key: s("k"),
                value: s("v"),
            },
        },
        FromRenderer::StorageChanged {
            session: false,
            edit: StorageEdit::Remove(s("k")),
        },
        FromRenderer::StorageChanged {
            session: false,
            edit: StorageEdit::Clear,
        },
        FromRenderer::UrlChanged {
            url: s("https://example.com/next"),
            replace: true,
        },
        FromRenderer::HistoryGo(-1),
    ];
    for (i, mode) in [FetchMode::Cors, FetchMode::NoCors, FetchMode::SameOrigin]
        .into_iter()
        .enumerate()
    {
        v.push(FromRenderer::Fetch {
            req: ReqId(41 + i as u32),
            url: s("https://example.com/api"),
            method: NetMethod::Post,
            headers: bv(vec![(s("content-type"), s("application/json"))]),
            body: (i == 0).then(|| bv(b"{}".to_vec())),
            mode,
            credentials: [
                Credentials::Omit,
                Credentials::SameOrigin,
                Credentials::Include,
            ][i],
        });
    }
    for (i, kind) in [
        ResourceKind::Stylesheet,
        ResourceKind::Image,
        ResourceKind::Font,
        ResourceKind::Script,
        ResourceKind::ModuleScript,
        ResourceKind::SystemFont,
    ]
    .into_iter()
    .enumerate()
    {
        v.push(FromRenderer::RequestResource {
            req: ReqId(100 + i as u32),
            url: s("https://cdn.example.net/x"),
            kind,
        });
    }
    for c in [
        CursorKind::Default,
        CursorKind::Pointer,
        CursorKind::Text,
        CursorKind::NotAllowed,
        CursorKind::Progress,
    ] {
        v.push(FromRenderer::CursorChanged(c));
    }
    v
}

fn header(name: &str, value: &str) -> Header {
    (s(name), s(value))
}

/// Every [`ToNet`] variant (and every nested variant) at least once.
pub fn sample_to_net() -> Vec<ToNet> {
    let mut v = Vec::new();
    let methods = [
        NetMethod::Get,
        NetMethod::Head,
        NetMethod::Post,
        NetMethod::Put,
        NetMethod::Delete,
        NetMethod::Patch,
        NetMethod::Options,
    ];
    let creds = [
        Credentials::Omit,
        Credentials::SameOrigin,
        Credentials::Include,
    ];
    for (i, destination) in [
        Destination::Document,
        Destination::Stylesheet,
        Destination::Image,
        Destination::Font,
        Destination::Download,
        Destination::Script,
        Destination::Fetch,
    ]
    .into_iter()
    .enumerate()
    {
        v.push(ToNet::Fetch {
            req: ReqId(50 + i as u32),
            url: s("https://example.com/r"),
            method: methods[i % methods.len()],
            headers: bv(vec![
                header("accept", "text/html"),
                header("accept-language", "th,en;q=0.5"),
            ]),
            body: (i == 2).then(|| bv(b"a=1&b=2".to_vec())),
            destination,
            top_level_site: s(SITE),
            initiator_site: (i % 2 == 0).then(|| s("https://example.org")),
            credentials: creds[i % 3],
        });
    }
    v.push(ToNet::Cancel(ReqId(50)));
    for kind in [DataKind::Cookies, DataKind::Cache, DataKind::Hsts] {
        v.push(ToNet::ClearData { kind, since: 0 });
    }
    v.push(ToNet::ClearData {
        kind: DataKind::Cache,
        since: u64::MAX,
    });
    v.push(ToNet::SetDocumentCookie {
        url: s("https://example.com/"),
        value: s("a=1; Path=/"),
    });
    v
}

/// Every [`FromNet`] variant (and every nested variant) at least once.
pub fn sample_from_net() -> Vec<FromNet> {
    let mut v = vec![
        FromNet::Response {
            req: ReqId(1),
            url: s("https://example.com/"),
            status: 200,
            headers: bv(vec![header("content-type", "text/html; charset=utf-8")]),
            body: BodyId(20),
            orb_blocked: false,
        },
        FromNet::Response {
            req: ReqId(2),
            url: s("https://example.com/f.zip"),
            status: 206,
            headers: BoundedVec::default(),
            body: BodyId(21),
            orb_blocked: true,
        },
        FromNet::BodyChunk {
            body: BodyId(10),
            bytes: Bytes::Inline(bv(vec![0xFF; 300])),
        },
        FromNet::BodyChunk {
            body: BodyId(10),
            bytes: Bytes::Shared {
                shm: ShmId(1),
                len: 4096,
            },
        },
        FromNet::BodyEnd { body: BodyId(10) },
        FromNet::DownloadProgress {
            req: ReqId(2),
            received: 10,
            total: Some(100),
        },
        FromNet::DownloadProgress {
            req: ReqId(2),
            received: 20,
            total: None,
        },
        FromNet::SandboxStatus(SandboxReport::Full),
        FromNet::SandboxStatus(SandboxReport::Reduced(s("restricted token"))),
        FromNet::SandboxStatus(SandboxReport::None),
        FromNet::SiteCookies {
            req: ReqId(1),
            has_cookies: true,
        },
        FromNet::SiteCookies {
            req: ReqId(2),
            has_cookies: false,
        },
        FromNet::DocumentCookies {
            req: ReqId(1),
            cookies: s("a=1; b=2"),
        },
    ];
    for error in [
        NetError::Dns,
        NetError::Connect,
        NetError::Tls,
        NetError::Certificate,
        NetError::Timeout,
        NetError::TooLarge,
        NetError::Blocked,
        NetError::Protocol,
        NetError::Cancelled,
    ] {
        v.push(FromNet::Failed {
            req: ReqId(3),
            error,
        });
    }
    v
}

/// Appends one segment of the fuzz input format.
pub fn push_segment<M: Message>(out: &mut Vec<u8>, kind: u8, msg: &M) {
    let mut payload = Vec::new();
    msg.encode_payload(&mut payload);
    out.push(kind);
    out.extend_from_slice(&msg.message_id().to_le_bytes());
    let len = u16::try_from(payload.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(payload.get(..usize::from(len)).unwrap_or_default());
}

/// A renderer channel after the handshake, with tiles 0–3 (regions 100–103) granted,
/// navigation 1 to `https://example.com/` sent with body 1, and one `Copy` and one `Find`
/// sent.
pub fn prepared_renderer_channel() -> RendererChannelState {
    let mut st = RendererChannelState::new();
    let tiles = (0..4).map(|i| (TileId(i), ShmId(100 + i))).collect();
    let sent = [
        ToRenderer::Hello {
            build: BUILD,
            renderer: RendererId(1),
            site: Some(s(SITE)),
        },
        ToRenderer::GrantTiles(bv(tiles)),
        ToRenderer::Navigate {
            nav: NavId(1),
            meta: meta("https://example.com/"),
            body: BodyId(1),
        },
        ToRenderer::Edit(EditCommand::Copy),
        ToRenderer::Find {
            text: s("a"),
            options: FindOptions::default(),
        },
    ];
    let mut ok = st.note_sent(&sent[0]).is_ok();
    ok &= st.accept(&FromRenderer::Ready { build: BUILD }).is_ok();
    for m in &sent[1..] {
        ok &= st.note_sent(m).is_ok();
    }
    assert!(ok, "prepared renderer channel");
    st
}

/// A network channel with fetch 1 (document, response with body 10 arrived), fetch 2
/// (download) and fetch 3 (image) pending.
pub fn prepared_net_channel() -> NetChannelState {
    let mut st = NetChannelState::new();
    let fetch = |req, destination| ToNet::Fetch {
        req: ReqId(req),
        url: s("https://example.com/"),
        method: NetMethod::Get,
        headers: BoundedVec::default(),
        body: None,
        destination,
        top_level_site: s(SITE),
        initiator_site: None,
        credentials: Credentials::Include,
    };
    let mut ok = st.note_sent(&fetch(1, Destination::Document)).is_ok();
    ok &= st.note_sent(&fetch(2, Destination::Download)).is_ok();
    ok &= st.note_sent(&fetch(3, Destination::Image)).is_ok();
    ok &= st
        .accept(&FromNet::Response {
            req: ReqId(1),
            url: s("https://example.com/"),
            status: 200,
            headers: BoundedVec::default(),
            body: BodyId(10),
            orb_blocked: false,
        })
        .is_ok();
    assert!(ok, "prepared net channel");
    st
}

/// Decodes `payload` as message `id` of `M`; on success checks the canonical encoding and the
/// frame round trip.
fn decode_checked<M: Message + PartialEq + std::fmt::Debug>(id: u16, payload: &[u8]) -> Option<M> {
    let msg = M::decode_payload(id, payload).ok()?;
    assert_eq!(msg.message_id(), id, "message id");
    let mut again = Vec::with_capacity(payload.len());
    msg.encode_payload(&mut again);
    assert_eq!(again, payload, "encoding is not canonical for {msg:?}");
    let mut wire = Vec::new();
    assert!(
        encode_frame(&msg, &mut wire).is_ok(),
        "frame of a decoded message"
    );
    assert_eq!(
        decode_frame::<M>(&wire).as_ref(),
        Ok(&msg),
        "frame round trip"
    );
    Some(msg)
}

/// One segment: `(kind, id, payload)`, advancing `rest`.
fn next_segment<'a>(rest: &mut &'a [u8]) -> Option<(u8, u16, &'a [u8])> {
    let (&kind, r) = rest.split_first()?;
    let (&[i0, i1, l0, l1], r) = r.split_first_chunk::<4>()?;
    let len = usize::from(u16::from_le_bytes([l0, l1])).min(r.len());
    let (payload, r) = r.split_at(len);
    *rest = r;
    Some((kind, u16::from_le_bytes([i0, i1]), payload))
}

/// Parses `wire` as one frame and decodes it as both message types of its interface.
fn wire_mode(wire: &[u8]) {
    let Ok(f) = FrameRef::parse(wire) else {
        return;
    };
    match f.interface {
        Interface::Renderer => {
            let _ = decode_checked::<ToRenderer>(f.message, f.payload);
            if decode_checked::<FromRenderer>(f.message, f.payload).is_some() {
                let mut st = prepared_renderer_channel();
                let _ = st.accept_wire(wire);
                assert_eq!(st.check_invariants(), Ok(()));
            }
        }
        Interface::Net => {
            let _ = decode_checked::<ToNet>(f.message, f.payload);
            if decode_checked::<FromNet>(f.message, f.payload).is_some() {
                let mut st = prepared_net_channel();
                let _ = st.accept_frame(&f.to_frame());
                assert_eq!(st.check_invariants(), Ok(()));
            }
        }
    }
}

/// The `ipc_renderer` fuzz target.
pub fn fuzz_renderer(data: &[u8]) {
    let Some((&mode, mut rest)) = data.split_first() else {
        return;
    };
    if mode == MODE_WIRE {
        wire_mode(rest);
        return;
    }
    let mut st = if mode & 1 == 1 {
        prepared_renderer_channel()
    } else {
        RendererChannelState::new()
    };
    let mut wire = Vec::new();
    for _ in 0..MAX_SEGMENTS {
        let Some((kind, id, payload)) = next_segment(&mut rest) else {
            break;
        };
        if kind & 1 == 0 {
            if let Some(msg) = decode_checked::<FromRenderer>(id, payload) {
                if kind & 2 == 0 {
                    let _ = st.accept(&msg);
                } else {
                    assert!(encode_frame(&msg, &mut wire).is_ok());
                    let res = st.accept_wire(&wire);
                    if let Ok(m) = res {
                        assert_eq!(m, msg);
                    }
                }
            }
        } else if let Some(msg) = decode_checked::<ToRenderer>(id, payload) {
            let _ = st.note_sent(&msg);
        }
        assert_eq!(st.check_invariants(), Ok(()));
    }
}

/// The `ipc_net` fuzz target.
pub fn fuzz_net(data: &[u8]) {
    let Some((&mode, mut rest)) = data.split_first() else {
        return;
    };
    if mode == MODE_WIRE {
        wire_mode(rest);
        return;
    }
    let mut st = if mode & 1 == 1 {
        prepared_net_channel()
    } else {
        NetChannelState::new()
    };
    for _ in 0..MAX_SEGMENTS {
        let Some((kind, id, payload)) = next_segment(&mut rest) else {
            break;
        };
        if kind & 1 == 0 {
            if let Some(msg) = decode_checked::<FromNet>(id, payload) {
                if kind & 2 == 0 {
                    let _ = st.accept(&msg);
                } else if let Ok(frame) = Frame::from_message(&msg) {
                    if let Ok(m) = st.accept_frame(&frame) {
                        assert_eq!(m, msg);
                    }
                }
            }
        } else if let Some(msg) = decode_checked::<ToNet>(id, payload) {
            let _ = st.note_sent(&msg);
        }
        assert_eq!(st.check_invariants(), Ok(()));
    }
}

/// A valid renderer conversation from a fresh channel, in the fuzz input format; every step
/// is accepted.
pub fn renderer_story() -> Vec<u8> {
    let mut out = vec![0u8];
    let to = |out: &mut Vec<u8>, m: ToRenderer| push_segment(out, 1, &m);
    let from = |out: &mut Vec<u8>, m: FromRenderer| push_segment(out, 0, &m);
    to(
        &mut out,
        ToRenderer::Hello {
            build: BUILD,
            renderer: RendererId(1),
            site: Some(s(SITE)),
        },
    );
    from(&mut out, FromRenderer::Ready { build: BUILD });
    to(
        &mut out,
        ToRenderer::GrantTiles(bv(vec![(TileId(0), ShmId(10)), (TileId(1), ShmId(11))])),
    );
    to(
        &mut out,
        ToRenderer::Navigate {
            nav: NavId(1),
            meta: meta("https://www.example.com/a"),
            body: BodyId(1),
        },
    );
    to(
        &mut out,
        ToRenderer::BodyChunk {
            body: BodyId(1),
            bytes: Bytes::Inline(bv(b"<title>t</title>".to_vec())),
        },
    );
    to(&mut out, ToRenderer::BodyEnd { body: BodyId(1) });
    from(
        &mut out,
        FromRenderer::DidCommitNavigation {
            nav: NavId(1),
            url: s("https://www.example.com/a"),
            title: s("t"),
        },
    );
    from(&mut out, FromRenderer::TitleChanged(s("t2")));
    let frame = |tile| FromRenderer::Frame {
        tiles: bv(vec![TileUpdate {
            tile: TileId(tile),
            x: 0,
            y: 0,
        }]),
        damage: IpcRect::default(),
        content: (800, 600),
        scroll: IpcPoint::default(),
    };
    from(&mut out, frame(0));
    push_segment(&mut out, 2, &frame(1));
    to(&mut out, ToRenderer::TilesReleased(bv(vec![TileId(0)])));
    from(&mut out, frame(0));
    from(
        &mut out,
        FromRenderer::RequestResource {
            req: ReqId(1),
            url: s("https://cdn.example.net/s.css"),
            kind: ResourceKind::Stylesheet,
        },
    );
    to(
        &mut out,
        ToRenderer::ResourceData {
            req: ReqId(1),
            meta: meta("https://cdn.example.net/s.css"),
            bytes: Bytes::Inline(bv(b"p{}".to_vec())),
        },
    );
    to(&mut out, ToRenderer::Edit(EditCommand::Copy));
    from(
        &mut out,
        FromRenderer::SelectionText(Bytes::Inline(bv(b"t".to_vec()))),
    );
    to(
        &mut out,
        ToRenderer::Find {
            text: s("t"),
            options: FindOptions::default(),
        },
    );
    from(
        &mut out,
        FromRenderer::FindResult {
            matches: 1,
            current: 1,
        },
    );
    to(&mut out, ToRenderer::Shutdown);
    out
}

/// A valid network conversation from a fresh channel, in the fuzz input format.
pub fn net_story() -> Vec<u8> {
    let mut out = vec![0u8];
    let mut fetches = sample_to_net();
    fetches.retain(|m| matches!(m, ToNet::Fetch { .. }));
    for m in &fetches {
        push_segment(&mut out, 1, m);
    }
    let from = [
        FromNet::Response {
            req: ReqId(50),
            url: s("https://example.com/r"),
            status: 200,
            headers: BoundedVec::default(),
            body: BodyId(1),
            orb_blocked: false,
        },
        FromNet::BodyChunk {
            body: BodyId(1),
            bytes: Bytes::Inline(bv(b"abc".to_vec())),
        },
        FromNet::BodyEnd { body: BodyId(1) },
        FromNet::DownloadProgress {
            req: ReqId(54),
            received: 5,
            total: Some(5),
        },
        FromNet::Failed {
            req: ReqId(51),
            error: NetError::Timeout,
        },
    ];
    for (i, m) in from.iter().enumerate() {
        push_segment(&mut out, if i % 2 == 0 { 0 } else { 2 }, m);
    }
    push_segment(&mut out, 1, &ToNet::Cancel(ReqId(52)));
    out
}

/// Seed inputs for both targets: the stories, every sample alone in both modes, and every
/// sample as a whole wire frame.
pub fn seed_inputs() -> Vec<Vec<u8>> {
    let mut seeds = vec![renderer_story(), net_story()];
    fn alone<M: Message>(seeds: &mut Vec<Vec<u8>>, kind: u8, msgs: &[M]) {
        for m in msgs {
            for mode in [0u8, 1] {
                let mut s = vec![mode];
                push_segment(&mut s, kind, m);
                seeds.push(s);
            }
            let mut wire = Vec::new();
            if encode_frame(m, &mut wire).is_ok() {
                let mut s = vec![MODE_WIRE];
                s.extend_from_slice(&wire);
                seeds.push(s);
            }
        }
    }
    alone(&mut seeds, 1, &sample_to_renderer());
    alone(&mut seeds, 0, &sample_from_renderer());
    alone(&mut seeds, 1, &sample_to_net());
    alone(&mut seeds, 0, &sample_from_net());
    seeds
}

/// Messages without strings or vectors ("fixed size", design §17 `ipc.frame_alloc`): encoding
/// and decoding them must not allocate. Built once, outside any measurement.
#[derive(Clone, Debug)]
pub struct FixedSizeSet {
    /// Browser → renderer.
    pub to_renderer: Vec<ToRenderer>,
    /// Renderer → browser.
    pub from_renderer: Vec<FromRenderer>,
    /// Browser → network.
    pub to_net: Vec<ToNet>,
    /// Network → browser.
    pub from_net: Vec<FromNet>,
}

impl FixedSizeSet {
    /// Every fixed-size message shape: input events, resize, scroll, lifecycle, body end,
    /// resource failure, frames without tiles, cursor, find result, caret, cancel, failure,
    /// progress.
    pub fn new() -> FixedSizeSet {
        let pos = IpcPoint {
            x: 640 * 64,
            y: 400 * 64,
        };
        let mods = Modifiers(Modifiers::CTRL);
        let mut to_renderer = vec![
            ToRenderer::Input(InputEvent::PointerMove {
                pos,
                buttons: 1,
                mods,
            }),
            ToRenderer::Input(InputEvent::PointerDown {
                pos,
                button: MouseButton::Primary,
                click_count: 2,
                mods,
            }),
            ToRenderer::Input(InputEvent::PointerUp {
                pos,
                button: MouseButton::Primary,
                mods,
            }),
            ToRenderer::Input(InputEvent::Wheel {
                pos,
                delta_x: 0,
                delta_y: -120 * 64,
                mode: WheelMode::Pixel,
                mods,
            }),
            ToRenderer::Input(InputEvent::KeyDown {
                key: Key::Named(NamedKey::ArrowDown),
                repeat: true,
                mods,
            }),
            ToRenderer::Input(InputEvent::KeyUp {
                key: Key::Named(NamedKey::F(5)),
                mods,
            }),
            ToRenderer::Input(InputEvent::FocusIn),
            ToRenderer::Resize {
                width: 1280,
                height: 800,
                scale_64: 64,
            },
            ToRenderer::ScrollTo(pos),
            ToRenderer::SetLifecycle(Lifecycle::Background),
            ToRenderer::BodyEnd { body: BodyId(3) },
            ToRenderer::ResourceFailed {
                req: ReqId(4),
                error: ResourceError::Cancelled,
            },
            ToRenderer::BodyChunk {
                body: BodyId(3),
                bytes: Bytes::Shared {
                    shm: ShmId(2),
                    len: 1 << 20,
                },
            },
            ToRenderer::Edit(EditCommand::Copy),
            ToRenderer::Shutdown,
        ];
        to_renderer.push(ToRenderer::Find {
            text: BoundedString::default(),
            options: FindOptions::default(),
        });
        let from_renderer = vec![
            FromRenderer::Ready { build: BUILD },
            FromRenderer::Frame {
                tiles: BoundedVec::default(),
                damage: IpcRect {
                    x: 0,
                    y: 0,
                    width: 64,
                    height: 64,
                },
                content: (1280, 9000),
                scroll: pos,
            },
            FromRenderer::CursorChanged(CursorKind::Pointer),
            FromRenderer::FindResult {
                matches: 10,
                current: 3,
            },
            FromRenderer::ImeCaret(Some(IpcRect::default())),
            FromRenderer::SelectionText(Bytes::Shared {
                shm: ShmId(1),
                len: 70_000,
            }),
        ];
        let to_net = vec![
            ToNet::Cancel(ReqId(9)),
            ToNet::ClearData {
                kind: DataKind::Cookies,
                since: 1_700_000_000,
            },
        ];
        let from_net = vec![
            FromNet::BodyEnd { body: BodyId(1) },
            FromNet::Failed {
                req: ReqId(1),
                error: NetError::Timeout,
            },
            FromNet::DownloadProgress {
                req: ReqId(1),
                received: 1 << 30,
                total: Some(1 << 31),
            },
            FromNet::BodyChunk {
                body: BodyId(1),
                bytes: Bytes::Shared {
                    shm: ShmId(3),
                    len: 1 << 20,
                },
            },
        ];
        FixedSizeSet {
            to_renderer,
            from_renderer,
            to_net,
            from_net,
        }
    }

    /// Number of messages in the set.
    pub fn len(&self) -> usize {
        self.to_renderer.len() + self.from_renderer.len() + self.to_net.len() + self.from_net.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Encodes every message as a whole frame into `wire` (reused), parses the frame without
    /// copying and decodes it back, checking it equals the original. Returns the number of
    /// wire bytes processed, or `None` if any message did not survive.
    pub fn cycle(&self, wire: &mut Vec<u8>) -> Option<usize> {
        fn one<M: Message + PartialEq>(m: &M, wire: &mut Vec<u8>) -> Option<usize> {
            encode_frame(m, wire).ok()?;
            let back = FrameRef::parse(wire).ok()?.message::<M>().ok()?;
            (back == *m).then_some(wire.len())
        }
        let mut bytes = 0;
        for m in &self.to_renderer {
            bytes += one(m, wire)?;
        }
        for m in &self.from_renderer {
            bytes += one(m, wire)?;
        }
        for m in &self.to_net {
            bytes += one(m, wire)?;
        }
        for m in &self.from_net {
            bytes += one(m, wire)?;
        }
        Some(bytes)
    }
}

impl Default for FixedSizeSet {
    fn default() -> Self {
        Self::new()
    }
}
