//! Every message variant round-trips through every encoding path (design §20.3 IP), the
//! encoding is canonical, and malformed payloads are errors of the expected kind.

use std::collections::BTreeSet;
use std::fmt::Debug;

use resincore_ipc::codec::{decode_exact, encode_to_vec};
use resincore_ipc::fuzzing::{
    sample_from_net, sample_from_renderer, sample_input_events, sample_to_net, sample_to_renderer,
};
use resincore_ipc::net::{Destination, NetError};
use resincore_ipc::renderer::Bytes;
use resincore_ipc::types::EditCommand;
use resincore_ipc::{
    Channel, Decode, DecodeError, Encode, Frame, FromNet, FromRenderer, InputEvent, Loopback,
    Message, NamedKey, ToNet, ToRenderer, decode_frame, encode_frame,
};

fn round_trip_all<M>(msgs: &[M], max_id: u16)
where
    M: Message + Encode + Decode + PartialEq + Debug + Clone,
{
    let mut ids = BTreeSet::new();
    let (a, b) = Loopback::pair();
    let mut a = Channel::new(a);
    let mut b = Channel::new(b);
    let mut wire = Vec::new();
    for m in msgs {
        ids.insert(m.message_id());
        // Payload form.
        let mut payload = Vec::new();
        m.encode_payload(&mut payload);
        assert_eq!(M::decode_payload(m.message_id(), &payload).as_ref(), Ok(m));
        // Tagged form: u16 id then the payload.
        let tagged = encode_to_vec(m);
        assert_eq!(tagged.get(..2), Some(&m.message_id().to_le_bytes()[..]));
        assert_eq!(tagged.get(2..), Some(&payload[..]));
        assert_eq!(decode_exact::<M>(&tagged).as_ref(), Ok(m));
        // Whole frame into a reused buffer.
        assert_eq!(encode_frame(m, &mut wire), Ok(()));
        assert_eq!(wire.len(), 8 + payload.len());
        assert_eq!(decode_frame::<M>(&wire).as_ref(), Ok(m));
        // Owned frame.
        let frame = Frame::from_message(m).expect("frame");
        assert_eq!(frame.message::<M>().as_ref(), Ok(m));
        let mut w2 = Vec::new();
        assert_eq!(frame.encode_into(&mut w2), Ok(()));
        assert_eq!(w2, wire);
        assert_eq!(Frame::decode(&wire).as_ref(), Ok(&frame));
        // Through the loopback transport.
        assert_eq!(a.send(m), Ok(()));
        assert_eq!(b.recv::<M>().as_ref(), Ok(m));
        // Trailing byte; every proper prefix is truncated.
        let mut long = payload.clone();
        long.push(0);
        assert_eq!(
            M::decode_payload(m.message_id(), &long),
            Err(DecodeError::TrailingBytes),
            "{m:?}"
        );
        for cut in 0..payload.len() {
            assert_eq!(
                M::decode_payload(m.message_id(), &payload[..cut]),
                Err(DecodeError::Truncated),
                "{m:?} cut at {cut}"
            );
        }
    }
    let all: BTreeSet<u16> = (1..=max_id).collect();
    assert_eq!(ids, all, "samples cover every message id");
    for id in [0, max_id + 1, u16::MAX] {
        assert_eq!(M::decode_payload(id, &[]), Err(DecodeError::BadTag(id)));
    }
}

#[test]
fn every_to_renderer_variant_round_trips() {
    round_trip_all(&sample_to_renderer(), ToRenderer::MAX_ID);
}

#[test]
fn every_from_renderer_variant_round_trips() {
    round_trip_all(&sample_from_renderer(), FromRenderer::MAX_ID);
}

#[test]
fn every_to_net_variant_round_trips() {
    round_trip_all(&sample_to_net(), ToNet::MAX_ID);
}

#[test]
fn every_from_net_variant_round_trips() {
    round_trip_all(&sample_from_net(), FromNet::MAX_ID);
}

/// Index of a variant; the `match` has no wildcard, so a new variant breaks the build here
/// until a sample covers it.
fn input_index(e: &InputEvent) -> usize {
    match e {
        InputEvent::PointerMove { .. } => 0,
        InputEvent::PointerDown { .. } => 1,
        InputEvent::PointerUp { .. } => 2,
        InputEvent::Wheel { .. } => 3,
        InputEvent::KeyDown { .. } => 4,
        InputEvent::KeyUp { .. } => 5,
        InputEvent::Text(_) => 6,
        InputEvent::FocusIn => 7,
        InputEvent::FocusOut => 8,
    }
}

fn named_index(k: &NamedKey) -> usize {
    match k {
        NamedKey::Enter => 0,
        NamedKey::Tab => 1,
        NamedKey::Space => 2,
        NamedKey::Backspace => 3,
        NamedKey::Delete => 4,
        NamedKey::Escape => 5,
        NamedKey::ArrowLeft => 6,
        NamedKey::ArrowRight => 7,
        NamedKey::ArrowUp => 8,
        NamedKey::ArrowDown => 9,
        NamedKey::Home => 10,
        NamedKey::End => 11,
        NamedKey::PageUp => 12,
        NamedKey::PageDown => 13,
        NamedKey::Insert => 14,
        NamedKey::ContextMenu => 15,
        NamedKey::F(_) => 16,
    }
}

#[test]
fn samples_cover_nested_variants() {
    let events = sample_input_events();
    let idx: BTreeSet<usize> = events.iter().map(input_index).collect();
    assert_eq!(idx, (0..9).collect());
    let named: BTreeSet<usize> = events
        .iter()
        .filter_map(|e| match e {
            InputEvent::KeyDown {
                key: resincore_ipc::Key::Named(k),
                ..
            } => Some(named_index(k)),
            _ => None,
        })
        .collect();
    assert_eq!(named, (0..17).collect());

    let edits: BTreeSet<u8> = sample_to_renderer()
        .iter()
        .filter_map(|m| match m {
            ToRenderer::Edit(c) => Some(match c {
                EditCommand::Copy => 0,
                EditCommand::Cut => 1,
                EditCommand::SelectAll => 2,
                EditCommand::Paste(_) => 3,
                EditCommand::Undo => 4,
                EditCommand::Redo => 5,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(edits, (0..6).collect());

    let bytes: BTreeSet<u8> = sample_from_net()
        .iter()
        .filter_map(|m| match m {
            FromNet::BodyChunk { bytes, .. } => Some(match bytes {
                Bytes::Inline(_) => 0,
                Bytes::Shared { .. } => 1,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(bytes, (0..2).collect());

    let errors: BTreeSet<u8> = sample_from_net()
        .iter()
        .filter_map(|m| match m {
            FromNet::Failed { error, .. } => Some(match error {
                NetError::Dns => 0,
                NetError::Connect => 1,
                NetError::Tls => 2,
                NetError::Certificate => 3,
                NetError::Timeout => 4,
                NetError::TooLarge => 5,
                NetError::Blocked => 6,
                NetError::Protocol => 7,
                NetError::Cancelled => 8,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(errors, (0..9).collect());

    let dests: BTreeSet<u8> = sample_to_net()
        .iter()
        .filter_map(|m| match m {
            ToNet::Fetch { destination, .. } => Some(match destination {
                Destination::Document => 0,
                Destination::Stylesheet => 1,
                Destination::Image => 2,
                Destination::Font => 3,
                Destination::Download => 4,
                Destination::Script => 5,
                Destination::Fetch => 6,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(dests, (0..7).collect());
}

#[test]
fn exact_wire_bytes_of_a_frame() {
    let msg = FromRenderer::FindResult {
        matches: 3,
        current: 1,
    };
    let mut wire = Vec::new();
    assert_eq!(encode_frame(&msg, &mut wire), Ok(()));
    assert_eq!(
        wire,
        [
            8, 0, 0, 0, // payload length
            1, 0, // interface: renderer
            9, 0, // message id: FindResult
            3, 0, 0, 0, // matches
            1, 0, 0, 0, // current
        ]
    );
    let hello = ToNet::Cancel(resincore_ipc::ReqId(0x0102_0304));
    assert_eq!(encode_frame(&hello, &mut wire), Ok(()));
    assert_eq!(wire, [4, 0, 0, 0, 2, 0, 2, 0, 4, 3, 2, 1]);
}

#[test]
fn every_message_id_with_garbage_never_panics() {
    let garbage: [&[u8]; 4] = [&[], &[0xFF; 64], &[0; 64], &[1; 9]];
    for id in 0..=u16::MAX {
        for g in garbage {
            let _ = ToRenderer::decode_payload(id, g);
            let _ = FromRenderer::decode_payload(id, g);
            let _ = ToNet::decode_payload(id, g);
            let _ = FromNet::decode_payload(id, g);
        }
    }
}
