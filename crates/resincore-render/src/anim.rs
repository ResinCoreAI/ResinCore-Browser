//! CSS animations and transitions of a page (css-animations design §3–§4).
//!
//! The page keeps the cascade result (the base styles) apart from the styles it shows while
//! animations are on: every cascade goes through [`Page::set_base_styles`], which starts and
//! stops animations and transitions, and [`Page::advance_animations`] samples them at a frame
//! time given by the host (the renderer has no clock of its own; ADR 0027) and lays out again
//! only when a style changed. Off by default: pages drawn by `render` and the reftests show
//! the base styles.

use resincore_css::Styles;
use resincore_css::anim::Animations;

use crate::page::Page;

/// Animation state of one page.
#[derive(Debug, Default)]
pub(crate) struct PageAnim {
    enabled: bool,
    runs: Animations,
    /// The cascade result while animations are on and some element has animation or
    /// transition values (`Page::styles` is then the sampled styles).
    base: Option<Styles>,
}

impl Page {
    /// Turn CSS animations and transitions on or off (off by default). On, animations start
    /// at the next [`Page::advance_animations`]; until then they show their start state.
    pub fn set_animations_enabled(&mut self, on: bool) {
        if on == self.anim.enabled {
            return;
        }
        self.anim.enabled = on;
        self.anim.runs = Animations::new();
        let base = match self.anim.base.take() {
            Some(b) => b,
            None => self.styles.clone(),
        };
        if on {
            self.anim.runs.update(&base, None);
            self.show(base);
        } else {
            self.styles = base;
        }
        self.rebuild_layout();
    }

    /// Match `@media (prefers-reduced-motion: reduce)` (`false`: `no-preference`, the
    /// default) and style the page again when it changes.
    pub fn set_reduced_motion(&mut self, reduce: bool) {
        if self.engine.reduced_motion() == reduce {
            return;
        }
        self.engine.set_reduced_motion(reduce);
        self.restyle();
    }

    /// The motion preference ([`Page::set_reduced_motion`]).
    pub fn reduced_motion(&self) -> bool {
        self.engine.reduced_motion()
    }

    /// Match `@media (prefers-color-scheme: …)` against `scheme` (default light) and draw a
    /// root whose `color-scheme` allows it in that scheme; the page is styled again when it
    /// changes.
    pub fn set_color_scheme(&mut self, scheme: resincore_css::ColorScheme) {
        if self.engine.color_scheme() == scheme {
            return;
        }
        self.engine.set_color_scheme(scheme);
        self.restyle();
    }

    /// The colour scheme preference ([`Page::set_color_scheme`]).
    pub fn color_scheme(&self) -> resincore_css::ColorScheme {
        self.engine.color_scheme()
    }

    /// Whether animations are on ([`Page::set_animations_enabled`]).
    pub fn animations_enabled(&self) -> bool {
        self.anim.enabled
    }

    /// Take new base styles after a cascade (`self.styles` is still what was shown): starts
    /// transitions and keeps animations that run on. The caller lays out again.
    pub(crate) fn set_base_styles(&mut self, styles: Styles) {
        if !self.anim.enabled || (styles.motion_nodes().is_empty() && self.anim.runs.is_empty()) {
            self.anim.base = None;
            self.anim.runs = Animations::new();
            self.styles = styles;
            return;
        }
        self.anim.runs.update(&styles, Some(&self.styles));
        self.show(styles);
    }

    /// Sample at the last frame time and show the result over `base`.
    fn show(&mut self, base: Styles) {
        if base.motion_nodes().is_empty() && self.anim.runs.is_empty() {
            self.anim.base = None;
            self.styles = base;
            return;
        }
        let (shown, _) = self.anim.runs.sample(None, &self.doc, &base);
        self.styles = shown;
        self.anim.base = Some(base);
    }

    /// Advance animations to frame time `now_ms` (milliseconds on the host's clock). Returns
    /// `true` if a style changed: the page was laid out again and must be repainted.
    pub fn advance_animations(&mut self, now_ms: u64) -> bool {
        let Some(base) = self.anim.base.as_ref() else {
            return false;
        };
        let t = i64::try_from(now_ms)
            .unwrap_or(i64::MAX)
            .saturating_mul(1000);
        let (shown, stats) = self.anim.runs.sample(Some(t), &self.doc, base);
        if !stats.changed {
            return false;
        }
        self.styles = shown;
        self.rebuild_layout();
        true
    }

    /// `true` while an animation or transition runs: the host should keep sending frame
    /// times.
    pub fn animating(&self) -> bool {
        self.anim.base.is_some() && self.anim.runs.is_active()
    }

    /// The styles from the last cascade, without animations.
    pub fn base_styles(&self) -> &Styles {
        self.anim.base.as_ref().unwrap_or(&self.styles)
    }
}
