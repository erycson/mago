//! Parses a file one top-level item at a time, so the caller can give each item its own
//! arena and release it before the next one.

use mago_allocator::prelude::*;
use mago_database::file::FileId;
use mago_span::Span;
use mago_syntax_core::input::Input;

use crate::T;
use crate::cst::Statement;
use crate::cst::cst::BodyFacts;
use crate::cst::cst::Namespace;
use crate::cst::cst::NamespaceBody;
use crate::cst::sequence::Sequence;
use crate::cst::trivia::Trivia;
use crate::error::ParseError;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::parser::State;
use crate::parser::internal::body_facts::YieldFrame;
use crate::parser::stream::Suspended;
use crate::parser::stream::TokenStream;
use crate::settings::ParserSettings;
use crate::token::TokenFacts;

/// One top-level item of a file. The statements of a namespace are items of their own,
/// between its start and the next start (or its end, when it has braces).
///
/// The cursor only hands the structure over and checks none of it: a `namespace` header
/// inside the braces of another one is an item like any other, and so is a bracketed
/// header after an unbracketed one.
#[derive(Debug)]
pub enum Item<'arena> {
    Statement(&'arena Statement<'arena>),
    /// `namespace X;` or `namespace X {`: the body of the node holds no statement.
    NamespaceStart(&'arena Namespace<'arena>),
    /// The `}` of a brace-delimited namespace.
    NamespaceEnd(Span),
}

/// An item and what the parser gathered while reading it, all in the arena of the item.
#[derive(Debug)]
pub struct Step<'arena> {
    pub item: Item<'arena>,
    /// The comments and blanks read since the previous step, which may include the ones
    /// that precede the next item.
    pub trivia: Sequence<'arena, Trivia<'arena>>,
    /// Offsets of the magic constant tokens and of the closure keywords, ascending.
    pub magic_targets: Sequence<'arena, u32>,
    /// The facts of the item as a list of one top-level statement.
    pub body_facts: BodyFacts,
}

#[derive(Debug)]
pub struct StatementCursor<'input> {
    stream: Option<Suspended<'input>>,
    state: State,
    /// Brace-delimited namespaces still open. A `namespace X;` header opens nothing, so
    /// it never changes which `}` closes a namespace, wherever it stands.
    open_braces: u32,
    done: bool,
}

impl<'input> StatementCursor<'input> {
    #[must_use]
    pub fn new(file_id: FileId, source_text: &'input [u8], settings: ParserSettings) -> Self {
        let lexer = Lexer::new(Input::new(file_id, source_text), settings.lexer);
        let stream = Some(Suspended::new(lexer, settings.token_hook));

        Self { stream, state: State::default(), open_braces: 0, done: false }
    }

    /// The token facts gathered by the token hook since the last call, or since the start
    /// for the first one: the cursor hands them over and starts gathering again. The
    /// offsets stay absolute, so the pieces of all the calls, added up in order, are the
    /// facts of a parse of the whole file.
    pub fn take_facts(&mut self) -> TokenFacts {
        self.stream.as_mut().map(Suspended::take_facts).unwrap_or_default()
    }

    /// The next item, allocated in `arena`; `None` at the end of the file.
    ///
    /// # Errors
    ///
    /// The first syntax error. The cursor ends there: a caller that wants the diagnostics
    /// of the whole file parses it at once.
    pub fn next_step<'arena, A>(&mut self, arena: &'arena A) -> Result<Option<Step<'arena>>, ParseError>
    where
        'input: 'arena,
        A: Arena,
    {
        if self.done {
            return Ok(None);
        }

        let Some(suspended) = self.stream.take() else {
            return Ok(None);
        };

        let stream = TokenStream::resume(arena, suspended);
        let mut parser = Parser { arena, state: core::mem::take(&mut self.state), stream, errors: Vec::new_in(arena) };
        let step = self.step(&mut parser);
        let first_error = parser.errors.first().cloned();
        self.state = parser.state;
        self.stream = Some(parser.stream.suspend());

        match (first_error, step) {
            (Some(error), _) | (None, Err(error)) => {
                self.done = true;
                Err(error)
            }
            (None, Ok(step)) => Ok(step),
        }
    }

    fn step<'arena, A>(&mut self, parser: &mut Parser<'input, 'arena, A>) -> Result<Option<Step<'arena>>, ParseError>
    where
        A: Arena,
    {
        let arena = parser.arena;
        if parser.stream.has_reached_eof()? {
            self.done = true;
            return if self.open_braces > 0 { Err(parser.stream.unexpected(None, &[T!["}"]])) } else { Ok(None) };
        }

        parser.state.yield_frames.push(YieldFrame::default());
        let mut statements = Vec::new_in(arena);
        let mut item = None;
        match parser.stream.peek_kind(0)? {
            Some(T!["}"]) if self.open_braces > 0 => {
                self.open_braces -= 1;
                item = Some(Item::NamespaceEnd(parser.stream.eat_span(T!["}"])?));
            }
            Some(T!["namespace"]) => {
                let namespace = parser.parse_namespace_header()?;
                self.open_braces += u32::from(matches!(namespace.body, NamespaceBody::BraceDelimited(_)));
                item = Some(Item::NamespaceStart(arena.alloc(namespace)));
            }
            _ => {
                let position_before = parser.stream.current_position();
                statements.push(parser.parse_statement()?);
                if parser.stream.current_position() == position_before {
                    let token = parser.stream.lookahead(0)?;
                    return Err(parser.stream.unexpected(token, &[]));
                }
            }
        }

        let statements = Sequence::new(statements);
        let frame = parser.state.yield_frames.pop().unwrap_or_default();
        let body_facts = frame.statement_facts(&statements);
        let item = match item.or_else(|| statements.nodes.first().map(Item::Statement)) {
            Some(item) => item,
            None => return Ok(None),
        };

        let mut offsets = core::mem::take(&mut parser.state.magic_targets);
        offsets.sort_unstable();
        let mut magic_targets = Vec::new_in(arena);
        for offset in offsets {
            magic_targets.push(offset);
        }

        Ok(Some(Step {
            item,
            trivia: parser.stream.get_trivia(),
            magic_targets: Sequence::new(magic_targets),
            body_facts,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_file_content;
    use crate::parser::parse_file_content_with_settings;
    use crate::token::TokenKind;

    /// The statements of a whole parse, with each namespace flattened as the cursor gives it.
    fn flatten(statements: &[Statement<'_>], out: &mut std::vec::Vec<String>) {
        for statement in statements {
            match statement {
                Statement::Namespace(namespace) => {
                    out.push("namespace".into());
                    match &namespace.body {
                        NamespaceBody::Implicit(body) => flatten(body.statements.nodes, out),
                        NamespaceBody::BraceDelimited(block) => {
                            flatten(block.statements.nodes, out);
                            out.push("end".into());
                        }
                    }
                }
                other => out.push(format!("{other:?}")),
            }
        }
    }

    fn walk(source: &[u8]) -> std::vec::Vec<String> {
        let mut cursor = StatementCursor::new(FileId::new(b"t.php"), source, ParserSettings::default());
        let mut out = std::vec::Vec::new();
        loop {
            let arena = LocalArena::new();
            match cursor.next_step(&arena) {
                Ok(Some(step)) => out.push(match step.item {
                    Item::Statement(statement) => format!("{statement:?}"),
                    Item::NamespaceStart(_) => "namespace".into(),
                    Item::NamespaceEnd(_) => "end".into(),
                }),
                Ok(None) => return out,
                Err(error) => panic!("{error:?}"),
            }
        }
    }

    fn same_as_whole_parse(source: &[u8]) {
        let arena = LocalArena::new();
        let program = parse_file_content(&arena, FileId::new(b"t.php"), source);
        assert!(program.errors.is_empty());
        let mut whole = std::vec::Vec::new();
        flatten(program.statements.nodes, &mut whole);
        let items = walk(source);
        for (at, (item, expected)) in items.iter().zip(&whole).enumerate() {
            let same = item.bytes().zip(expected.bytes()).take_while(|(a, b)| a == b).count();
            let from = same.saturating_sub(120);
            assert!(
                item == expected,
                "item {at} differs at {same}:\n{}\n{}",
                &item[from..item.len().min(same + 200)],
                &expected[from..expected.len().min(same + 200)]
            );
        }
        assert_eq!(items.len(), whole.len());
    }

    #[test]
    fn items_are_the_statements_of_the_whole_parse() {
        same_as_whole_parse(
            b"<html><?php\n/** d */\nfunction f(&$x) { return \"{$x}\"; }\n$a = [__LINE__];\n?>\ntext <?= $a ?>\n<?php if ($a): ?>x<?php endif; class C { public function g() { yield 1; } }\ndeclare(ticks=1) { echo 1; }\n__halt_compiler(); raw <?php",
        );
        same_as_whole_parse(b"<?php namespace A\\B; use C; function f() {} namespace D; const E = 1;");
        same_as_whole_parse(b"<?php namespace A { function f() {} } namespace { echo 1; }");
        same_as_whole_parse(b"<?php namespace A { namespace B { } } namespace C; namespace D { } echo 1;");
    }

    /// What the cursor gives for a file, with the namespace headers named and `error` where it ends.
    fn outline(source: &[u8]) -> std::vec::Vec<String> {
        let mut cursor = StatementCursor::new(FileId::new(b"t.php"), source, ParserSettings::default());
        let mut out = std::vec::Vec::new();
        loop {
            let arena = LocalArena::new();
            match cursor.next_step(&arena) {
                Ok(Some(step)) => out.push(match step.item {
                    Item::Statement(_) => "statement".into(),
                    Item::NamespaceStart(namespace) => {
                        let name = namespace.name.map(|name| String::from_utf8_lossy(name.value()).into_owned());
                        let end = if matches!(namespace.body, NamespaceBody::Implicit(_)) { ";" } else { " {" };
                        format!("start {}{end}", name.unwrap_or_default())
                    }
                    Item::NamespaceEnd(_) => "end".into(),
                }),
                Ok(None) => return out,
                Err(_) => {
                    out.push("error".into());
                    return out;
                }
            }
        }
    }

    #[test]
    fn a_namespace_header_is_an_item_wherever_it_stands() {
        assert_eq!(
            outline(b"<?php namespace A { namespace B; echo 1; }"),
            ["statement", "start A {", "start B;", "statement", "end"]
        );
        assert_eq!(
            outline(b"<?php namespace A { namespace B { } }"),
            ["statement", "start A {", "start B {", "end", "end"]
        );
        assert_eq!(outline(b"<?php namespace A; namespace B { }"), ["statement", "start A;", "start B {", "end"]);
        assert_eq!(
            outline(b"<?php namespace A { namespace B { } namespace C; namespace D; } echo 1;"),
            ["statement", "start A {", "start B {", "end", "start C;", "start D;", "end", "statement"]
        );
    }

    /// Token hook that counts and records every token, so the facts tell where each one was read.
    fn record(facts: &mut TokenFacts, _kind: TokenKind, offset: u32, value: &[u8]) {
        facts.words[0] += 1;
        facts.words[1] += value.len() as u64;
        facts.sites.get_or_insert_with(std::vec::Vec::new).push((offset, u64::from(offset) ^ value.len() as u64));
    }

    #[test]
    fn the_facts_taken_step_by_step_add_up_to_those_of_the_whole_parse() {
        let source: &[u8] = b"<?php namespace A { function f() { return 1 + 2; } }\n$a = [1, 2];\n?>\ntext <?= $a ?>\n";
        let settings = ParserSettings { token_hook: Some(record), ..ParserSettings::default() };

        let arena = LocalArena::new();
        let whole = parse_file_content_with_settings(&arena, FileId::new(b"t.php"), source, settings).token_facts.clone();
        assert!(whole.words[0] > 20);

        let mut cursor = StatementCursor::new(FileId::new(b"t.php"), source, settings);
        let mut sum = TokenFacts::default();
        let mut pieces = 0;
        loop {
            let arena = LocalArena::new();
            let more = match cursor.next_step(&arena) {
                Ok(step) => step.is_some(),
                Err(error) => panic!("{error:?}"),
            };
            let piece = cursor.take_facts();
            for (total, part) in sum.words.iter_mut().zip(piece.words) {
                *total += part;
            }
            if let Some(sites) = piece.sites {
                sum.sites.get_or_insert_with(std::vec::Vec::new).extend(sites);
                pieces += 1;
            }
            if !more {
                break;
            }
        }

        assert!(pieces > 1, "the facts came in {pieces} piece");
        assert_eq!(sum, whole);
        assert_eq!(cursor.take_facts(), TokenFacts::default());
    }

    #[test]
    fn a_syntax_error_ends_the_cursor() {
        for source in [
            b"<?php $a = ;".as_slice(),
            b"<?php namespace A { echo 1;".as_slice(),
            b"<?php namespace A; }".as_slice(),
            b"<?php namespace A { namespace B; } }".as_slice(),
        ] {
            let mut cursor = StatementCursor::new(FileId::new(b"t.php"), source, ParserSettings::default());
            let arena = LocalArena::new();
            let mut failed = false;
            loop {
                match cursor.next_step(&arena) {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => failed = true,
                }
            }
            assert!(failed);
        }
    }
}
