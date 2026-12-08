//! The fuzz target bodies run over a seed corpus and many deterministic mutations of it, and
//! random bytes go through every decoder: nothing panics (design §18, §20.3 IP). The stories in
//! the seed corpus are accepted step by step by the channel states.

use resincore_ipc::fuzzing::{
    MODE_WIRE, fuzz_net, fuzz_renderer, net_story, prepared_renderer_channel, push_segment,
    renderer_story, sample_from_net, sample_from_renderer, sample_to_net, sample_to_renderer,
    seed_inputs,
};
use resincore_ipc::{
    FrameRef, FromNet, FromRenderer, Message, NetChannelState, RendererChannelState, ToNet,
    ToRenderer, decode_frame,
};

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }

    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

/// One to four random edits: flip, set, insert, delete, truncate, duplicate a range, or set a
/// little-endian length-like `u32` to an interesting value.
fn mutate(seed: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut v = seed.to_vec();
    for _ in 0..=rng.below(4) {
        let len = v.len();
        match rng.below(7) {
            0 if len > 0 => {
                let i = rng.below(len);
                v[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len);
                v[i] = [0, 1, 2, 0x7F, 0x80, 0xFE, 0xFF][rng.below(7)];
            }
            2 => {
                let i = rng.below(len + 1);
                v.insert(i, rng.byte());
            }
            3 if len > 0 => {
                v.remove(rng.below(len));
            }
            4 => v.truncate(rng.below(len + 1)),
            5 if len > 0 => {
                let a = rng.below(len);
                let b = (a + rng.below(16)).min(len);
                let chunk = v[a..b].to_vec();
                let at = rng.below(v.len() + 1);
                v.splice(at..at, chunk);
            }
            _ if len >= 4 => {
                let i = rng.below(len - 3);
                let value: u32 = [0, 1, 64, 0xFFFF, 0x1_0000, 1 << 20, u32::MAX][rng.below(7)];
                v[i..i + 4].copy_from_slice(&value.to_le_bytes());
            }
            _ => v.push(rng.byte()),
        }
    }
    v
}

#[test]
fn fuzz_bodies_accept_the_seed_corpus() {
    for seed in seed_inputs() {
        fuzz_renderer(&seed);
        fuzz_net(&seed);
    }
}

#[test]
fn fuzz_bodies_survive_mutations() {
    let seeds = seed_inputs();
    let mut rng = Rng(0x0DDB_1A5E_5BAD_5EED);
    let stories = [renderer_story(), net_story()];
    for i in 0..40_000 {
        // Half of the inputs mutate a multi-step story, so the state machines see long runs.
        let seed = if i % 2 == 0 {
            &stories[rng.below(2)]
        } else {
            &seeds[rng.below(seeds.len())]
        };
        let input = mutate(seed, &mut rng);
        fuzz_renderer(&input);
        fuzz_net(&input);
    }
}

/// Random sequences of valid sample messages in both directions, from both start states: the
/// state machines see every kind of order. Checks that the runs really reach both outcomes.
#[test]
fn random_message_orders_reach_the_state_machines() {
    let to_r = sample_to_renderer();
    let from_r = sample_from_renderer();
    let to_n = sample_to_net();
    let from_n = sample_from_net();
    let mut rng = Rng(0x5EC0_17E5_0F0E_0001);
    let (mut accepted, mut rejected) = (0u32, 0u32);
    for i in 0..4_000 {
        let prepared = i % 2 == 1;
        let steps = 5 + rng.below(36);
        let mut r_input = vec![u8::from(prepared)];
        let mut n_input = vec![u8::from(prepared)];
        let mut st = if prepared {
            prepared_renderer_channel()
        } else {
            RendererChannelState::new()
        };
        for _ in 0..steps {
            if rng.below(2) == 0 {
                let m = &to_r[rng.below(to_r.len())];
                push_segment(&mut r_input, 1, m);
                let _ = st.note_sent(m);
            } else {
                let m = &from_r[rng.below(from_r.len())];
                push_segment(&mut r_input, (rng.below(2) * 2) as u8, m);
                match st.accept(m) {
                    Ok(()) => accepted += 1,
                    Err(_) => rejected += 1,
                }
            }
            if rng.below(2) == 0 {
                push_segment(&mut n_input, 1, &to_n[rng.below(to_n.len())]);
            } else {
                let kind = (rng.below(2) * 2) as u8;
                push_segment(&mut n_input, kind, &from_n[rng.below(from_n.len())]);
            }
        }
        fuzz_renderer(&r_input);
        fuzz_net(&n_input);
    }
    assert!(accepted > 1_000, "accepted {accepted}");
    assert!(rejected > 1_000, "rejected {rejected}");
}

#[test]
fn random_bytes_never_panic_any_decoder() {
    let mut rng = Rng(0xC0FF_EE00_1234_5678);
    let mut buf = Vec::new();
    for i in 0..60_000 {
        buf.clear();
        let len = rng.below(if i % 10 == 0 { 600 } else { 48 });
        buf.extend((0..len).map(|_| rng.byte()));
        // Bias message ids toward the defined ones.
        let id = if i % 4 == 0 {
            rng.next() as u16
        } else {
            rng.below(20) as u16
        };
        let _ = ToRenderer::decode_payload(id, &buf);
        let _ = FromRenderer::decode_payload(id, &buf);
        let _ = ToNet::decode_payload(id, &buf);
        let _ = FromNet::decode_payload(id, &buf);
        let _ = FrameRef::parse(&buf);
        let _ = decode_frame::<FromRenderer>(&buf);
        fuzz_renderer(&buf);
        let mut wire_mode = vec![MODE_WIRE];
        wire_mode.extend_from_slice(&buf);
        fuzz_net(&wire_mode);
    }
}

/// Splits a story into its segments and feeds them to a fresh state, requiring every step to
/// be accepted.
fn walk<To: Message, From: Message>(
    story: &[u8],
    mut sent: impl FnMut(&To) -> bool,
    mut got: impl FnMut(&From) -> bool,
) -> usize {
    let mut rest = &story[1..];
    let mut steps = 0;
    while let [kind, i0, i1, l0, l1, tail @ ..] = rest {
        let id = u16::from_le_bytes([*i0, *i1]);
        let len = usize::from(u16::from_le_bytes([*l0, *l1]));
        let (payload, after) = tail.split_at(len);
        if kind & 1 == 1 {
            let m = To::decode_payload(id, payload).expect("story message decodes");
            assert!(sent(&m), "step {steps} refused");
        } else {
            let m = From::decode_payload(id, payload).expect("story message decodes");
            assert!(got(&m), "step {steps} rejected");
        }
        steps += 1;
        rest = after;
    }
    steps
}

#[test]
fn stories_are_accepted_step_by_step() {
    let st = std::cell::RefCell::new(RendererChannelState::new());
    let n = walk::<ToRenderer, FromRenderer>(
        &renderer_story(),
        |m| st.borrow_mut().note_sent(m).is_ok(),
        |m| st.borrow_mut().accept(m).is_ok(),
    );
    assert!(n > 15);
    assert!(st.borrow().is_ready());

    let st = std::cell::RefCell::new(NetChannelState::new());
    let n = walk::<ToNet, FromNet>(
        &net_story(),
        |m| st.borrow_mut().note_sent(m).is_ok(),
        |m| st.borrow_mut().accept(m).is_ok(),
    );
    assert!(n > 8);
    // One sample fetch per destination (seven); the story ends two of them.
    assert_eq!(st.borrow().pending(), 5);
}
