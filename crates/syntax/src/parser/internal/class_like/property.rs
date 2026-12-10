use mago_span::HasSpan;

use crate::T;
use crate::cst::cst::AttributeList;
use crate::cst::cst::BodyFacts;
use crate::cst::cst::HookedProperty;
use crate::cst::cst::Modifier;
use crate::cst::cst::PlainProperty;
use crate::cst::cst::Property;
use crate::cst::cst::PropertyAbstractItem;
use crate::cst::cst::PropertyConcreteItem;
use crate::cst::cst::PropertyHook;
use crate::cst::cst::PropertyHookAbstractBody;
use crate::cst::cst::PropertyHookBody;
use crate::cst::cst::PropertyHookConcreteBody;
use crate::cst::cst::PropertyHookConcreteExpressionBody;
use crate::cst::cst::PropertyHookList;
use crate::cst::cst::PropertyItem;
use crate::cst::sequence::Sequence;
use crate::cst::sequence::TokenSeparatedSequence;
use crate::error::ParseError;
use crate::parser::Parser;
use crate::parser::internal::body_facts::YieldFrame;
use mago_allocator::prelude::*;

impl<'arena, A> Parser<'_, 'arena, A>
where
    A: Arena,
{
    pub(crate) fn parse_property_with_attributes_and_modifiers(
        &mut self,
        attributes: Sequence<'arena, AttributeList<'arena>>,
        modifiers: Sequence<'arena, Modifier<'arena>>,
    ) -> Result<Property<'arena>, ParseError> {
        let var = self.maybe_expect_keyword(T!["var"])?;
        let hint = self.parse_optional_type_hint()?;
        let item = self.parse_property_item()?;

        let next = self.stream.peek_kind(0)?;
        if matches!(next, Some(T!["{"])) {
            return Ok(Property::Hooked(HookedProperty {
                attribute_lists: attributes,
                modifiers,
                var,
                hint,
                item,
                hook_list: self.parse_property_hook_list()?,
            }));
        }

        Ok(Property::Plain(PlainProperty {
            attribute_lists: attributes,
            modifiers,
            var,
            hint,
            items: {
                let mut items = self.new_vec_of(item);
                let mut commas = self.new_vec();
                if matches!(next, Some(T![","])) {
                    commas.push(self.stream.consume()?);

                    loop {
                        let item = self.parse_property_item()?;
                        items.push(item);

                        match self.stream.peek_kind(0)? {
                            Some(T![","]) => {
                                commas.push(self.stream.consume()?);
                            }
                            _ => {
                                break;
                            }
                        }
                    }
                }

                TokenSeparatedSequence::new(items, commas)
            },
            terminator: self.parse_terminator()?,
        }))
    }

    fn parse_property_item(&mut self) -> Result<PropertyItem<'arena>, ParseError> {
        Ok(match self.stream.peek_kind(1)? {
            Some(T!["="]) => PropertyItem::Concrete(self.parse_property_concrete_item()?),
            _ => PropertyItem::Abstract(self.parse_property_abstract_item()?),
        })
    }

    fn parse_property_abstract_item(&mut self) -> Result<PropertyAbstractItem<'arena>, ParseError> {
        Ok(PropertyAbstractItem { variable: self.parse_direct_variable()? })
    }

    fn parse_property_concrete_item(&mut self) -> Result<PropertyConcreteItem<'arena>, ParseError> {
        Ok(PropertyConcreteItem {
            variable: self.parse_direct_variable()?,
            equals: self.stream.eat_span(T!["="])?,
            value: self.parse_expression()?,
        })
    }

    pub(crate) fn parse_optional_property_hook_list(&mut self) -> Result<Option<PropertyHookList<'arena>>, ParseError> {
        Ok(match self.stream.peek_kind(0)? {
            Some(T!["{"]) => Some(self.parse_property_hook_list()?),
            _ => None,
        })
    }

    fn parse_property_hook_list(&mut self) -> Result<PropertyHookList<'arena>, ParseError> {
        Ok(PropertyHookList {
            left_brace: self.stream.eat_span(T!["{"])?,
            hooks: {
                let mut hooks = self.new_vec();
                loop {
                    if matches!(self.stream.peek_kind(0)?, Some(T!["}"])) {
                        break;
                    }

                    let hook = self.parse_property_hook()?;
                    hooks.push(hook);
                }

                Sequence::new(hooks)
            },
            right_brace: self.stream.eat_span(T!["}"])?,
        })
    }

    fn parse_property_hook(&mut self) -> Result<PropertyHook<'arena>, ParseError> {
        let attribute_lists = self.parse_attribute_list_sequence()?;
        let ampersand = if self.stream.is_at(T!["&"])? { Some(self.stream.eat_span(T!["&"])?) } else { None };
        let modifiers = self.parse_modifier_sequence()?;
        let name = self.parse_local_identifier()?;
        let parameter_list = self.parse_optional_function_like_parameter_list()?;
        let (body, facts) = self.parse_property_hook_body()?;

        Ok(PropertyHook {
            attribute_lists,
            ampersand,
            modifiers,
            name,
            parameter_list,
            body,
            facts,
        })
    }

    fn parse_property_hook_body(&mut self) -> Result<(PropertyHookBody<'arena>, BodyFacts), ParseError> {
        let next = self.stream.lookahead(0)?.ok_or_else(|| self.stream.unexpected(None, &[]))?;

        Ok(match next.kind {
            T![";"] => (PropertyHookBody::Abstract(self.parse_property_hook_abstract_body()?), BodyFacts::default()),
            T!["{"] | T!["=>"] => {
                let (body, facts) = self.parse_property_hook_concrete_body()?;
                (PropertyHookBody::Concrete(body), facts)
            }
            _ => return Err(self.stream.unexpected(Some(next), T![";", "{", "=>"])),
        })
    }

    fn parse_property_hook_abstract_body(&mut self) -> Result<PropertyHookAbstractBody, ParseError> {
        Ok(PropertyHookAbstractBody { semicolon: self.stream.eat_span(T![";"])? })
    }

    fn parse_property_hook_concrete_body(&mut self) -> Result<(PropertyHookConcreteBody<'arena>, BodyFacts), ParseError> {
        let next = self.stream.lookahead(0)?.ok_or_else(|| self.stream.unexpected(None, &[]))?;

        Ok(match next.kind {
            T!["{"] => {
                let (block, facts) = self.parse_body_block()?;
                (PropertyHookConcreteBody::Block(block), facts)
            }
            T!["=>"] => {
                let (body, facts) = self.parse_property_hook_concrete_expression_body()?;
                (PropertyHookConcreteBody::Expression(body), facts)
            }
            _ => return Err(self.stream.unexpected(Some(next), T!["{", "=>"])),
        })
    }

    fn parse_property_hook_concrete_expression_body(
        &mut self,
    ) -> Result<(PropertyHookConcreteExpressionBody<'arena>, BodyFacts), ParseError> {
        self.state.yield_frames.push(YieldFrame::default());
        let arrow = self.stream.eat_span(T!["=>"]);
        let expression = self.parse_expression();
        let frame = self.state.yield_frames.pop().unwrap_or_default();
        let arrow = arrow?;
        let expression = expression?;
        let facts = frame.expression_facts(expression.span());
        let semicolon = self.stream.eat_span(T![";"])?;
        Ok((PropertyHookConcreteExpressionBody { arrow, expression, semicolon }, facts))
    }
}
