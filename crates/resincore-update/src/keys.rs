//! Public keys trusted to sign update manifests.
//!
//! Each entry is a base64-encoded raw 32-byte ed25519 public key. To rotate,
//! add the new key, ship a release signed with the old key, then sign with the
//! new key and remove the old one in a later release. The private key never
//! enters the repository: it lives only in the CI secret
//! `RESINCORE_UPDATE_SIGNING_KEY` (see `cargo xtask keygen`).

/// Trusted manifest signing keys (CI key first, offline backup second).
pub const TRUSTED_KEYS: &[&str] = &[
    // 2026-12-06: initial release key.
    "hnW8oM7Kst3oStBTj5xGhJFGY6NOmHTTMNebD7bom4o=",
    // 2026-12-06: offline backup key. Its private half is kept off CI and is
    // used only to sign a release that revokes a compromised CI key.
    "aCHZ7S+seRV/ss0glNdgzHDVb440h/brXI7/njibFJ0=",
];
