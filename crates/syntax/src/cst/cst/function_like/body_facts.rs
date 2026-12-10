use mago_span::Span;

/// Facts about a function-like body that the parser collects while it walks the
/// body, so that consumers read them from the node instead of walking the tree again.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct BodyFacts {
    /// The first top-level statement of the body that contains a `yield`. A `yield` inside a
    /// nested function-like, class or anonymous class belongs to that one and does not count.
    /// For an arrow function, the span of its expression.
    pub first_yield: Option<Span>,
    /// The first top-level statement of the body that contains a `yield from`. For an arrow
    /// function, the span of its expression.
    pub first_yield_from: Option<Span>,
}
