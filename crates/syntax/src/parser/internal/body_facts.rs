use mago_span::HasSpan;
use mago_span::Span;

use crate::cst::cst::Block;
use crate::cst::cst::BodyFacts;
use crate::cst::cst::Expression;
use crate::cst::cst::Statement;
use crate::cst::sequence::Sequence;
use crate::error::ParseError;
use crate::parser::Parser;
use mago_allocator::prelude::*;

/// The offsets of the first `yield` and of the first `yield from` seen in one function-like
/// body. A nested function-like, class or anonymous class opens its own frame, so the
/// `yield`s it holds never reach this one.
#[derive(Debug, Default)]
pub(crate) struct YieldFrame {
    first_yield: Option<u32>,
    first_yield_from: Option<u32>,
    has_static: bool,
    has_unset: bool,
}

impl YieldFrame {
    /// The facts of a body whose top-level statements are `statements`.
    pub(crate) fn statement_facts(&self, statements: &Sequence<'_, Statement<'_>>) -> BodyFacts {
        BodyFacts {
            first_yield: self.first_yield.and_then(|offset| statement_at(statements, offset)),
            first_yield_from: self.first_yield_from.and_then(|offset| statement_at(statements, offset)),
            has_static: self.has_static,
            has_unset: self.has_unset,
        }
    }

    /// The facts of a body that is one expression spanning `span`.
    pub(crate) fn expression_facts(&self, span: Span) -> BodyFacts {
        BodyFacts {
            first_yield: self.first_yield.map(|_| span),
            first_yield_from: self.first_yield_from.map(|_| span),
            has_static: self.has_static,
            has_unset: self.has_unset,
        }
    }
}

impl<'arena, A> Parser<'_, 'arena, A>
where
    A: Arena,
{
    /// Records a `yield` (or `yield from`, when `from`) starting at `offset` in the innermost
    /// body. Outside any body there is nothing to record.
    pub(crate) fn note_yield(&mut self, offset: u32, from: bool) {
        if let Some(frame) = self.state.yield_frames.last_mut() {
            frame.first_yield.get_or_insert(offset);
            if from {
                frame.first_yield_from.get_or_insert(offset);
            }
        }
    }

    /// Records a static variable statement (`unset` when `unset`) in the innermost body.
    pub(crate) fn note_statement_kind(&mut self, unset: bool) {
        if let Some(frame) = self.state.yield_frames.last_mut() {
            if unset {
                frame.has_unset = true;
            } else {
                frame.has_static = true;
            }
        }
    }

    /// Parses the block of a function-like body inside its own yield frame, and returns the
    /// block with the facts of its top-level statements.
    pub(crate) fn parse_body_block(&mut self) -> Result<(Block<'arena>, BodyFacts), ParseError> {
        self.state.yield_frames.push(YieldFrame::default());
        let block = self.parse_block();
        let frame = self.state.yield_frames.pop().unwrap_or_default();
        let block = block?;
        let facts = frame.statement_facts(&block.statements);
        Ok((block, facts))
    }

    /// Parses the expression of an arrow function inside its own yield frame. Its facts hold
    /// the expression's span wherever a `yield` was seen.
    pub(crate) fn parse_arrow_body(&mut self) -> Result<(&'arena Expression<'arena>, BodyFacts), ParseError> {
        self.state.yield_frames.push(YieldFrame::default());
        let expression = self.parse_expression();
        let frame = self.state.yield_frames.pop().unwrap_or_default();
        let expression = expression?;
        let facts = frame.expression_facts(expression.span());
        Ok((expression, facts))
    }
}

/// The span of the top-level statement that holds the byte at `offset`.
fn statement_at(statements: &Sequence<'_, Statement<'_>>, offset: u32) -> Option<Span> {
    statements
        .iter()
        .map(HasSpan::span)
        .find(|span| span.start.offset <= offset && offset < span.end.offset)
}
