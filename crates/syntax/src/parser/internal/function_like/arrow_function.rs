use crate::T;
use crate::cst::cst::ArrowFunction;
use crate::cst::cst::Closure;
use crate::cst::cst::DirectVariable;
use crate::cst::cst::Expression;
use crate::cst::cst::function_like::parameter::FunctionLikeParameterList;
use crate::walker::Walker;
use crate::cst::cst::AttributeList;
use crate::cst::sequence::Sequence;
use crate::error::ParseError;
use crate::parser::Parser;
use mago_allocator::prelude::*;

impl<'arena, A> Parser<'_, 'arena, A>
where
    A: Arena,
{
    pub(crate) fn parse_arrow_function_with_attributes(
        &mut self,
        attributes: Sequence<'arena, AttributeList<'arena>>,
    ) -> Result<ArrowFunction<'arena>, ParseError> {
        let r#static = self.maybe_expect_keyword(T!["static"])?;
        let r#fn = self.expect_keyword(T!["fn"])?;
        self.state.magic_targets.push(r#fn.span.start.offset);
        let ampersand = if self.stream.is_at(T!["&"])? { Some(self.stream.eat_span(T!["&"])?) } else { None };
        let parameter_list = self.parse_function_like_parameter_list()?;
        let return_type_hint = self.parse_optional_function_like_return_type_hint()?;
        let arrow = self.stream.eat_span(T!["=>"])?;
        let (expression, facts) = self.parse_arrow_body()?;
        let captures = self.arrow_captures(&parameter_list, expression);

        Ok(ArrowFunction {
            attribute_lists: attributes,
            r#static,
            r#fn,
            ampersand,
            parameter_list,
            return_type_hint,
            arrow,
            expression,
            captures,
            facts,
        })
    }
}

#[derive(Default)]
struct CaptureContext<'arena> {
    bound: std::vec::Vec<&'arena [u8]>,
    captures: std::vec::Vec<DirectVariable<'arena>>,
    arrow_depth: usize,
}

/// The variables an arrow function reads from its enclosing scope: a variable bound by the
/// arrow or by a nested arrow is local, a nested closure contributes only its `use` list.
struct CaptureWalker;

impl<'ast, 'arena> Walker<'ast, 'arena, CaptureContext<'arena>> for CaptureWalker {
    fn walk_in_direct_variable(&self, variable: &'ast DirectVariable<'arena>, context: &mut CaptureContext<'arena>) {
        if context.arrow_depth == 0
            || variable.name == b"$this"
            || variable.name == b"$GLOBALS"
            || context.bound.contains(&variable.name)
            || context.captures.iter().any(|captured| captured.name == variable.name)
        {
            return;
        }
        context.captures.push(variable.clone());
    }

    fn walk_arrow_function(&self, arrow: &'ast ArrowFunction<'arena>, context: &mut CaptureContext<'arena>) {
        let bound_count = context.bound.len();
        context.arrow_depth = context.arrow_depth.saturating_add(1);
        context
            .bound
            .extend(arrow.parameter_list.parameters.iter().map(|parameter| parameter.variable.name));
        self.walk_expression(arrow.expression, context);
        context.bound.truncate(bound_count);
        context.arrow_depth = context.arrow_depth.saturating_sub(1);
    }

    fn walk_closure(&self, closure: &'ast Closure<'arena>, context: &mut CaptureContext<'arena>) {
        if let Some(use_clause) = &closure.use_clause {
            for captured in &use_clause.variables {
                self.walk_direct_variable(&captured.variable, context);
            }
        }
    }
}

impl<'arena, A> Parser<'_, 'arena, A>
where
    A: Arena,
{
    /// The variables an arrow function with `parameter_list` and body `expression` reads from
    /// its enclosing scope, in order of first read.
    pub(crate) fn arrow_captures(
        &self,
        parameter_list: &FunctionLikeParameterList<'arena>,
        expression: &'arena Expression<'arena>,
    ) -> Sequence<'arena, DirectVariable<'arena>> {
        let mut context = CaptureContext {
            bound: parameter_list.parameters.iter().map(|parameter| parameter.variable.name).collect(),
            captures: std::vec::Vec::new(),
            arrow_depth: 1,
        };
        CaptureWalker.walk_expression(expression, &mut context);
        let mut captures = self.new_vec();
        for variable in context.captures {
            captures.push(variable);
        }
        Sequence::new(captures)
    }
}