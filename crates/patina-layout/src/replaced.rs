//! Replaced boxes (phase-3 design §6.3): layout knows only an intrinsic size and ratio, which
//! the page supplies through [`ReplacedSource`] — image sizes from WP-IM, form control sizes
//! from WP-IX. WP-L1 owns the layout of every replaced box and wires the source into
//! [`crate::LayoutInput`].

use patina_dom::NodeId;

/// Intrinsic dimensions of a replaced element. Sizes are 1/64 px.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ReplacedContent {
    /// Natural width and height, if known.
    pub intrinsic: Option<(i32, i32)>,
    /// Natural aspect ratio (width, height), if known.
    pub ratio: Option<(u32, u32)>,
}

/// Answers "how big is this replaced element by itself?".
pub trait ReplacedSource {
    /// Intrinsic content of `node` (an `<img>`, form control, ...), or `None` if `node` is not
    /// replaced content this source knows about.
    fn replaced(&self, node: NodeId) -> Option<ReplacedContent>;
}

/// A source that knows no replaced content (phase-2 behaviour: sizes from attributes only).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoReplaced;

impl ReplacedSource for NoReplaced {
    fn replaced(&self, _node: NodeId) -> Option<ReplacedContent> {
        None
    }
}
