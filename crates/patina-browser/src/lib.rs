//! Headless browser shell core (phase-3 design §5): tabs, navigation, the chrome UI, input
//! routing and the tile compositor. It takes events and draws into a `Canvas`; `winit` stays in
//! `apps/patina-shell`, so everything here is tested without a window.
//!
//! P0 status: empty; WP-BR fills it in.
