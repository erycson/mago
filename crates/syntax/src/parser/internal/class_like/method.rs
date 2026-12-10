use crate::T;
use crate::cst::cst::AttributeList;
use crate::cst::cst::BodyFacts;
use crate::cst::cst::Method;
use crate::cst::cst::MethodAbstractBody;
use crate::cst::cst::MethodBody;
use crate::cst::cst::Modifier;
use crate::cst::sequence::Sequence;
use crate::error::ParseError;
use crate::parser::Parser;
use mago_allocator::prelude::*;

impl<'arena, A> Parser<'_, 'arena, A>
where
    A: Arena,
{
    pub(crate) fn parse_method_with_attributes_and_modifiers(
        &mut self,
        attributes: Sequence<'arena, AttributeList<'arena>>,
        modifiers: Sequence<'arena, Modifier<'arena>>,
    ) -> Result<Method<'arena>, ParseError> {
        let function = self.expect_keyword(T!["function"])?;
        let ampersand = if self.stream.is_at(T!["&"])? { Some(self.stream.eat_span(T!["&"])?) } else { None };
        let name = self.parse_local_identifier()?;
        let parameter_list = self.parse_function_like_parameter_list()?;
        let return_type_hint = self.parse_optional_function_like_return_type_hint()?;
        let (body, facts) = self.parse_method_body()?;

        Ok(Method {
            attribute_lists: attributes,
            modifiers,
            function,
            ampersand,
            name,
            parameter_list,
            return_type_hint,
            body,
            facts,
        })
    }

    fn parse_method_body(&mut self) -> Result<(MethodBody<'arena>, BodyFacts), ParseError> {
        Ok(match self.stream.peek_kind(0)? {
            Some(T![";" | "?>"]) => {
                let terminator = self.parse_terminator()?;
                (MethodBody::Abstract(MethodAbstractBody { terminator }), BodyFacts::default())
            }
            _ => {
                let (block, facts) = self.parse_body_block()?;
                (MethodBody::Concrete(block), facts)
            }
        })
    }
}
