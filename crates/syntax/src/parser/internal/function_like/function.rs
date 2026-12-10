use crate::T;
use crate::cst::cst::AttributeList;
use crate::cst::cst::Function;
use crate::cst::sequence::Sequence;
use crate::error::ParseError;
use crate::parser::Parser;
use mago_allocator::prelude::*;

impl<'arena, A> Parser<'_, 'arena, A>
where
    A: Arena,
{
    pub(crate) fn parse_function_with_attributes(
        &mut self,
        attributes: Sequence<'arena, AttributeList<'arena>>,
    ) -> Result<Function<'arena>, ParseError> {
        let function = self.expect_keyword(T!["function"])?;
        let ampersand = if self.stream.is_at(T!["&"])? { Some(self.stream.eat_span(T!["&"])?) } else { None };
        let name = self.parse_local_identifier()?;
        let parameter_list = self.parse_function_like_parameter_list()?;
        let return_type_hint = self.parse_optional_function_like_return_type_hint()?;
        let (body, facts) = self.parse_body_block()?;

        Ok(Function {
            attribute_lists: attributes,
            function,
            ampersand,
            name,
            parameter_list,
            return_type_hint,
            body,
            facts,
        })
    }
}
