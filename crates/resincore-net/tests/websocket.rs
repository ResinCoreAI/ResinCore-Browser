//! WebSocket (RFC 6455) end to end against a scripted server on loopback,
//! through the public API only. The server side uses the same public codec.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use resincore_net::ws::{self, CloseFrame, Message, Opcode, WsError, WsLimits};
use resincore_net::{Client, Error, Headers};

/// Reads the handshake, answers it, then runs `script`. Returns the URL
/// and the server thread, which yields the request head it saw.
fn server(
    answer: impl Fn(&str) -> String + Send + 'static,
    script: impl FnOnce(&mut Peer) + Send + 'static,
) -> (String, JoinHandle<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("ws://{}/chat?room=1", l.local_addr().unwrap());
    let t = thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b).unwrap();
            head.push(b[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let key = head
            .lines()
            .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
            .unwrap()
            .to_owned();
        // One byte per char (Latin-1), so answers can carry raw frame bytes.
        let bytes: Vec<u8> = answer(&key).chars().map(|c| c as u8).collect();
        s.write_all(&bytes).unwrap();
        let mut peer = Peer { s, buf: Vec::new() };
        script(&mut peer);
        head
    });
    (url, t)
}

fn ok_answer(key: &str) -> String {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\n\r\n",
        ws::accept_key(key)
    )
}

struct Peer {
    s: TcpStream,
    buf: Vec<u8>,
}

impl Peer {
    fn send(&mut self, fin: bool, op: Opcode, payload: &[u8]) {
        let mut out = Vec::new();
        ws::encode_frame(&mut out, fin, op, payload, None);
        self.s.write_all(&out).unwrap();
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        self.s.write_all(bytes).unwrap();
    }

    /// The next frame from the client (which must be masked).
    fn recv(&mut self) -> ws::Frame {
        loop {
            if let Some((f, n)) = ws::parse_frame(&self.buf, &WsLimits::default(), true).unwrap() {
                self.buf.drain(..n);
                return f;
            }
            let mut tmp = [0u8; 4096];
            let n = self.s.read(&mut tmp).unwrap();
            assert!(n > 0, "client closed");
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }
}

fn connect(url: &str) -> ws::WebSocket {
    Client::new().websocket(url, &[], &Headers::new()).unwrap()
}

#[test]
fn echo_fragments_ping_and_server_close() {
    let (url, t) = server(ok_answer, |p| {
        let f = p.recv();
        assert_eq!(
            (f.opcode, f.payload.as_slice()),
            (Opcode::Text, &b"hello"[..])
        );
        p.send(true, Opcode::Text, b"hello back");
        let f = p.recv();
        assert_eq!((f.opcode, f.payload.len()), (Opcode::Binary, 70_000));
        // A fragmented message with a ping in the middle.
        p.send(false, Opcode::Binary, &[1, 2]);
        p.send(true, Opcode::Ping, b"are you there");
        p.send(true, Opcode::Continuation, &[3]);
        let pong = p.recv();
        assert_eq!(
            (pong.opcode, pong.payload.as_slice()),
            (Opcode::Pong, &b"are you there"[..])
        );
        let mut close = 1001u16.to_be_bytes().to_vec();
        close.extend_from_slice(b"going away");
        p.send(true, Opcode::Close, &close);
        let echo = p.recv();
        assert_eq!(
            (echo.opcode, echo.payload.as_slice()),
            (Opcode::Close, &1001u16.to_be_bytes()[..])
        );
    });
    let socket = connect(&url);
    assert_eq!(socket.protocol(), "");
    socket.send_text("hello").unwrap();
    assert_eq!(socket.recv().unwrap(), Message::Text("hello back".into()));
    socket.send_binary(&vec![9; 70_000]).unwrap();
    assert_eq!(socket.recv().unwrap(), Message::Binary(vec![1, 2, 3]));
    assert_eq!(
        socket.recv().unwrap(),
        Message::Close(Some(CloseFrame {
            code: 1001,
            reason: "going away".into()
        }))
    );
    assert!(matches!(socket.recv(), Err(WsError::Closed)));
    assert!(matches!(socket.send_text("late"), Err(WsError::Closed)));
    let head = t.join().unwrap();
    assert!(head.starts_with("GET /chat?room=1 HTTP/1.1\r\n"), "{head}");
    assert!(head.contains("Upgrade: websocket\r\n"));
    assert!(head.contains("Sec-WebSocket-Version: 13\r\n"));
}

#[test]
fn frames_sent_with_the_handshake_are_not_lost() {
    let (url, t) = server(
        |key| {
            // The 101 and the first frame arrive in one write.
            let mut a = ok_answer(key);
            a.push_str("\u{81}\u{2}hi");
            a
        },
        |p| {
            let f = p.recv();
            assert_eq!(f.opcode, Opcode::Close);
            p.send(true, Opcode::Close, &f.payload);
        },
    );
    let socket = connect(&url);
    assert_eq!(socket.recv().unwrap(), Message::Text("hi".into()));
    socket.close(Some(1000), "done").unwrap();
    assert_eq!(
        socket.recv().unwrap(),
        Message::Close(Some(CloseFrame {
            code: 1000,
            reason: "done".into()
        }))
    );
    t.join().unwrap();
}

#[test]
fn client_close_handshake_and_argument_checks() {
    let (url, t) = server(ok_answer, |p| {
        let f = p.recv();
        assert_eq!(f.opcode, Opcode::Close);
        assert_eq!(&f.payload[..2], &3000u16.to_be_bytes());
        assert_eq!(&f.payload[2..], b"bye");
        p.send(true, Opcode::Close, &f.payload[..2]);
    });
    let socket = connect(&url);
    assert!(matches!(
        socket.close(Some(1001), ""),
        Err(WsError::InvalidArgument(_))
    ));
    assert!(matches!(
        socket.close(Some(1000), &"x".repeat(124)),
        Err(WsError::InvalidArgument(_))
    ));
    assert!(matches!(
        socket.send_ping(&[0; 126]),
        Err(WsError::InvalidArgument(_))
    ));
    socket.close(Some(3000), "bye").unwrap();
    assert!(matches!(socket.send_text("x"), Err(WsError::Closed)));
    assert!(matches!(socket.recv().unwrap(), Message::Close(Some(c)) if c.code == 3000));
    t.join().unwrap();
}

#[test]
fn protocol_errors_close_with_the_right_code() {
    for (bad, code) in [
        (vec![0x81u8, 0x80, 0, 0, 0, 0], 1002u16), // masked server frame
        (vec![0xc1, 0x00], 1002),                  // RSV1 without an extension
        (vec![0x81, 0x01, 0xff], 1007),            // text that is not UTF-8
        (vec![0x88, 0x01, 0x03], 1002),            // one-byte close body
    ] {
        let (url, t) = server(ok_answer, move |p| {
            p.send_raw(&bad);
            let f = p.recv();
            assert_eq!(f.opcode, Opcode::Close);
            assert_eq!(f.payload, code.to_be_bytes());
        });
        let socket = connect(&url);
        let e = socket.recv().unwrap_err();
        assert_eq!(e.close_code(), Some(code), "{e}");
        assert!(matches!(socket.recv(), Err(WsError::Closed)));
        t.join().unwrap();
    }
}

#[test]
fn send_from_one_thread_while_another_waits_in_recv() {
    let (url, t) = server(ok_answer, |p| {
        for i in 0..20 {
            let f = p.recv();
            assert_eq!(f.payload, format!("m{i}").as_bytes());
        }
        p.send(true, Opcode::Text, b"all received");
        let f = p.recv();
        p.send(true, Opcode::Close, &f.payload);
    });
    let socket = Arc::new(connect(&url));
    let reader = {
        let socket = socket.clone();
        thread::spawn(move || socket.recv().unwrap())
    };
    thread::sleep(Duration::from_millis(50)); // the reader is now blocked in recv
    for i in 0..20 {
        socket.send_text(&format!("m{i}")).unwrap();
    }
    assert_eq!(reader.join().unwrap(), Message::Text("all received".into()));
    socket.close(None, "").unwrap();
    assert_eq!(socket.recv().unwrap(), Message::Close(None));
    t.join().unwrap();
}

#[test]
fn subprotocols_and_extra_headers() {
    let (url, t) = server(
        |key| {
            let mut a = ok_answer(key);
            a.insert_str(a.len() - 2, "Sec-WebSocket-Protocol: v2.chat\r\n");
            a
        },
        |_| {},
    );
    let mut h = Headers::new();
    h.push("Origin", "https://example.com").unwrap();
    let socket = Client::new()
        .websocket(&url, &["v1.chat", "v2.chat"], &h)
        .unwrap();
    assert_eq!(socket.protocol(), "v2.chat");
    let head = t.join().unwrap();
    assert!(head.contains("Sec-WebSocket-Protocol: v1.chat, v2.chat\r\n"));
    assert!(head.contains("Origin: https://example.com\r\n"));
}

#[test]
fn handshake_failures() {
    let bad_accept = |_: &str| {
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: AAAAAAAAAAAAAAAAAAAAAAAAAAA=\r\n\r\n"
            .to_owned()
    };
    let not_101 = |_: &str| "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_owned();
    let unrequested_protocol = |key: &str| {
        let mut a = ok_answer(key);
        a.insert_str(a.len() - 2, "Sec-WebSocket-Protocol: other\r\n");
        a
    };
    for answer in [
        Box::new(bad_accept) as Box<dyn Fn(&str) -> String + Send>,
        Box::new(not_101),
        Box::new(unrequested_protocol),
    ] {
        let (url, t) = server(answer, |_| {});
        let r = Client::new().websocket(&url, &["chat"], &Headers::new());
        assert!(matches!(r, Err(Error::Protocol(_))), "{r:?}");
        t.join().unwrap();
    }
}

#[test]
fn policy_applies_to_websocket_urls() {
    let r = Client::new()
        .https_only(true)
        .websocket("ws://127.0.0.1:1/", &[], &Headers::new());
    assert!(matches!(r, Err(Error::InsecureScheme)));
    let r = Client::new().allowed_hosts(["example.com"]).websocket(
        "wss://other.example/",
        &[],
        &Headers::new(),
    );
    assert!(matches!(r, Err(Error::HostNotAllowed(_))));
    let r = Client::new().websocket("https://example.com/", &[], &Headers::new());
    assert!(matches!(r, Err(Error::UnsupportedScheme(_))));
    let mut h = Headers::new();
    h.push("Sec-WebSocket-Key", "x").unwrap();
    let (url, _t) = server(ok_answer, |_| {});
    let r = Client::new().websocket(&url, &[], &h);
    assert!(matches!(r, Err(Error::InvalidHeader)), "{r:?}");
}
