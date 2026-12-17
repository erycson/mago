//! The scanner of the script mode, the one almost every token of a PHP file is lexed in.
//!
//! It dispatches on the first byte of the token, as the re2c scanner of the Zend engine does. Only the
//! tokens that are rare or long (numbers, comments, strings, here/nowdocs, casts, qualified names) call
//! out of the dispatch, so the common ones run through no more code than they need.

use mago_database::file::HasFileId;
use mago_syntax_core::float_exponent;
use mago_syntax_core::float_separator;
use mago_syntax_core::number_sign;
use mago_syntax_core::start_of_binary_number;
use mago_syntax_core::start_of_float_number;
use mago_syntax_core::start_of_hexadecimal_number;
use mago_syntax_core::start_of_identifier;
use mago_syntax_core::start_of_octal_number;
use mago_syntax_core::start_of_octal_or_float_number;
use mago_syntax_core::utils::is_part_of_identifier;
use mago_syntax_core::utils::read_digits_of_base;

use crate::error::SyntaxError;
use crate::lexer::IDENT_START_TABLE;
use crate::lexer::Lexer;
use crate::lexer::internal::consts::casts_starting_with;
use crate::lexer::internal::keyword::lookup_keyword;
use crate::lexer::internal::mode::HaltStage;
use crate::lexer::internal::mode::Interpolation;
use crate::lexer::internal::mode::LexerMode;
use crate::lexer::internal::utils::NumberKind;
use crate::lexer::matches_literal_double_quote_string;
use crate::lexer::matches_start_of_double_quote_heredoc_document;
use crate::lexer::matches_start_of_heredoc_document;
use crate::lexer::matches_start_of_nowdoc_document;
use crate::lexer::read_document_indentation;
use crate::lexer::read_literal_string;
use crate::lexer::read_start_of_heredoc_document;
use crate::lexer::read_start_of_nowdoc_document;
use crate::lexer::scan_multi_line_comment;
use crate::lexer::scan_single_line_comment;
use crate::token::DocumentKind;
use crate::token::Token;
use crate::token::TokenKind;

/// Returns the offset one past the last byte of the identifier that starts at `first`, whose first byte
/// the caller has already checked.
#[inline(always)]
fn identifier_end(bytes: &[u8], first: usize) -> usize {
    let mut end = first + 1;
    while let Some(byte) = bytes.get(end)
        && is_part_of_identifier(byte)
    {
        end += 1;
    }

    end
}

impl<'input> Lexer<'input> {
    /// Scans the next token of the script mode. The caller has checked that the input is not at its end.
    #[inline(never)]
    pub(super) fn advance_script(&mut self) -> Option<Result<Token<'input>, SyntaxError>> {
        if self.expect_string_varname {
            return Some(Ok(self.string_variable_name()));
        }

        let bytes = self.input.as_bytes();
        let len = bytes.len();
        let entry = self.input.current_offset();
        let pos = self.input.whitespaces_end(entry);

        if pos > entry {
            // An interpolation counts the tokens it lexes up to its end offset: it keeps them all.
            if !self.skip_whitespace || self.interpolating {
                self.input.set_offset(pos);

                // SAFETY: `entry <= pos <= len`, because `whitespaces_end` stops at the end of the input.
                let value = unsafe { bytes.get_unchecked(entry..pos) };

                return Some(Ok(Token { kind: TokenKind::Whitespace, start: self.input.position_at(entry), value }));
            }

            if pos >= len {
                self.input.set_offset(pos);

                return None;
            }
        }

        let first = *bytes.get(pos)?;

        // The byte `i` places after the first one, or 0 past the end: no operator has a 0 in it.
        let at = |i: usize| bytes.get(pos + i).copied().unwrap_or(0);

        let (kind, length) = match first {
            b';' => (TokenKind::Semicolon, 1),
            b',' => (TokenKind::Comma, 1),
            b')' => (TokenKind::RightParenthesis, 1),
            b'[' => (TokenKind::LeftBracket, 1),
            b']' => (TokenKind::RightBracket, 1),
            b'{' => (TokenKind::LeftBrace, 1),
            b'}' => (TokenKind::RightBrace, 1),
            b'~' => (TokenKind::Tilde, 1),
            b'@' => (TokenKind::At, 1),
            start_of_identifier!() => {
                let end = identifier_end(bytes, pos);

                if self.var_offset_depth > 0 {
                    (TokenKind::OffsetString, end - pos)
                } else if matches!(first, b'b' | b'B')
                    && !self.interpolating
                    && matches!((at(1), at(2), at(3)), (b'\'' | b'"', _, _) | (b'<', b'<', b'<'))
                {
                    match self.binary_prefixed(pos) {
                        Ok(found) => found,
                        Err(error) => return Some(Err(error)),
                    }
                } else if bytes.get(end) == Some(&b'\\')
                    && bytes.get(end + 1).is_some_and(|&next| IDENT_START_TABLE[next as usize])
                {
                    self.qualified_identifier(pos, end)
                } else {
                    // SAFETY: `pos < end <= len`, because `identifier_end` stays inside the input.
                    let word = unsafe { bytes.get_unchecked(pos..end) };
                    let has_set_suffix = || bytes.get(end..end + 5).is_some_and(|rest| rest.eq_ignore_ascii_case(b"(set)"));

                    match lookup_keyword(word) {
                        None => (TokenKind::Identifier, end - pos),
                        Some(TokenKind::Public) if has_set_suffix() => (TokenKind::PublicSet, end - pos + 5),
                        Some(TokenKind::Private) if has_set_suffix() => (TokenKind::PrivateSet, end - pos + 5),
                        Some(TokenKind::Protected) if has_set_suffix() => (TokenKind::ProtectedSet, end - pos + 5),
                        Some(TokenKind::HaltCompiler) => {
                            self.mode = LexerMode::Halt(HaltStage::LookingForLeftParenthesis);

                            (TokenKind::HaltCompiler, end - pos)
                        }
                        Some(keyword) => (keyword, end - pos),
                    }
                }
            }
            b'$' => match at(1) {
                start_of_identifier!() => (TokenKind::Variable, identifier_end(bytes, pos + 1) - pos),
                b'{' => (TokenKind::DollarLeftBrace, 2),
                _ => (TokenKind::Dollar, 1),
            },
            b'!' => match (at(1), at(2)) {
                (b'=', b'=') => (TokenKind::BangEqualEqual, 3),
                (b'=', _) => (TokenKind::BangEqual, 2),
                _ => (TokenKind::Bang, 1),
            },
            b'&' => match at(1) {
                b'&' => (TokenKind::AmpersandAmpersand, 2),
                b'=' => (TokenKind::AmpersandEqual, 2),
                _ => (TokenKind::Ampersand, 1),
            },
            b'?' => match (at(1), at(2)) {
                (b'?', b'=') => (TokenKind::QuestionQuestionEqual, 3),
                (b'-', b'>') => (TokenKind::QuestionMinusGreaterThan, 3),
                (b'?', _) => (TokenKind::QuestionQuestion, 2),
                (b'>', _) => {
                    self.mode = LexerMode::Inline;

                    (TokenKind::CloseTag, 2)
                }
                _ => (TokenKind::Question, 1),
            },
            b'=' => match (at(1), at(2)) {
                (b'=', b'=') => (TokenKind::EqualEqualEqual, 3),
                (b'>', _) => (TokenKind::EqualGreaterThan, 2),
                (b'=', _) => (TokenKind::EqualEqual, 2),
                _ => (TokenKind::Equal, 1),
            },
            b'.' => match (at(1), at(2)) {
                (b'.', b'.') => (TokenKind::DotDotDot, 3),
                (b'=', _) => (TokenKind::DotEqual, 2),
                (b'0'..=b'9', _) if self.var_offset_depth == 0 => self.float_without_integer_part(pos),
                _ => (TokenKind::Dot, 1),
            },
            b'<' => match (at(1), at(2)) {
                (b'=', b'>') => (TokenKind::LessThanEqualGreaterThan, 3),
                (b'<', b'=') => (TokenKind::LeftShiftEqual, 3),
                (b'<', b'<') => self.document_start(pos, 0).unwrap_or((TokenKind::LeftShift, 2)),
                (b'<', _) => (TokenKind::LeftShift, 2),
                (b'=', _) => (TokenKind::LessThanEqual, 2),
                (b'>', _) => (TokenKind::LessThanGreaterThan, 2),
                _ => (TokenKind::LessThan, 1),
            },
            b'>' => match (at(1), at(2)) {
                (b'>', b'=') => (TokenKind::RightShiftEqual, 3),
                (b'>', _) => (TokenKind::RightShift, 2),
                (b'=', _) => (TokenKind::GreaterThanEqual, 2),
                _ => (TokenKind::GreaterThan, 1),
            },
            b'*' => match (at(1), at(2)) {
                (b'*', b'=') => (TokenKind::AsteriskAsteriskEqual, 3),
                (b'*', _) => (TokenKind::AsteriskAsterisk, 2),
                (b'=', _) => (TokenKind::AsteriskEqual, 2),
                _ => (TokenKind::Asterisk, 1),
            },
            b'+' => match at(1) {
                b'+' => (TokenKind::PlusPlus, 2),
                b'=' => (TokenKind::PlusEqual, 2),
                _ => (TokenKind::Plus, 1),
            },
            b'-' => match at(1) {
                b'-' => (TokenKind::MinusMinus, 2),
                b'>' => (TokenKind::MinusGreaterThan, 2),
                b'=' => (TokenKind::MinusEqual, 2),
                _ => (TokenKind::Minus, 1),
            },
            b'%' => match at(1) {
                b'=' => (TokenKind::PercentEqual, 2),
                _ => (TokenKind::Percent, 1),
            },
            b':' => match at(1) {
                b':' => (TokenKind::ColonColon, 2),
                _ => (TokenKind::Colon, 1),
            },
            b'|' => match at(1) {
                b'=' => (TokenKind::PipeEqual, 2),
                b'|' => (TokenKind::PipePipe, 2),
                b'>' => (TokenKind::PipeGreaterThan, 2),
                _ => (TokenKind::Pipe, 1),
            },
            b'^' => match at(1) {
                b'=' => (TokenKind::CaretEqual, 2),
                _ => (TokenKind::Caret, 1),
            },
            b'/' => match at(1) {
                b'=' => (TokenKind::SlashEqual, 2),
                b'/' => {
                    let comment = scan_single_line_comment(bytes.get(pos + 2..).unwrap_or(&[]));

                    (TokenKind::SingleLineComment, 2 + comment)
                }
                // A comment opener needs a third byte: at the very end `/*` is a slash and an asterisk.
                b'*' if pos + 2 < len => match self.multi_line_comment(pos) {
                    Ok(found) => found,
                    Err(error) => return Some(Err(error)),
                },
                _ => (TokenKind::Slash, 1),
            },
            b'#' => match at(1) {
                b'[' => (TokenKind::HashLeftBracket, 2),
                _ => {
                    let comment = scan_single_line_comment(bytes.get(pos + 1..).unwrap_or(&[]));

                    (TokenKind::HashComment, 1 + comment)
                }
            },
            b'`' => {
                self.mode = LexerMode::ShellExecuteString(Interpolation::None);

                (TokenKind::Backtick, 1)
            }
            b'\'' => {
                self.input.set_offset(pos);

                read_literal_string(&self.input, b'\'', 0)
            }
            b'"' => {
                self.input.set_offset(pos);

                if matches_literal_double_quote_string(&self.input, 0) {
                    read_literal_string(&self.input, b'"', 0)
                } else {
                    self.mode = LexerMode::DoubleQuoteString(Interpolation::None);

                    (TokenKind::DoubleQuote, 1)
                }
            }
            b'(' => {
                // A cast is the parenthesis, a type word and the closing parenthesis, with blanks around the word.
                let mut next = pos + 1;
                while bytes.get(next).is_some_and(u8::is_ascii_whitespace) {
                    next += 1;
                }

                let casts = casts_starting_with(bytes.get(next).map_or(0, |byte| byte | 0x20));
                if casts.is_empty() { (TokenKind::LeftParenthesis, 1) } else { self.cast(pos, casts) }
            }
            b'\\' => match at(1) {
                start_of_identifier!() => self.fully_qualified_identifier(pos),
                _ => (TokenKind::NamespaceSeparator, 1),
            },
            b'0'..=b'9' => match self.number(pos) {
                Ok(found) => found,
                Err(error) => return Some(Err(error)),
            },
            _ => {
                let position = self.input.position_at(pos);
                self.input.set_offset(pos + 1);

                return Some(Err(SyntaxError::UnrecognizedToken(self.file_id(), first, position)));
            }
        };

        let end = (pos + length).min(len);
        self.input.set_offset(end);

        // SAFETY: `pos < len` and `end = min(pos + length, len)` with `length >= 1`, so `pos < end <= len`.
        let value = unsafe { bytes.get_unchecked(pos..end) };

        Some(Ok(Token { kind, start: self.input.position_at(pos), value }))
    }

    /// The name of a `${name}` variable: the lexer expects it right after the `${`.
    #[inline(never)]
    fn string_variable_name(&mut self) -> Token<'input> {
        self.expect_string_varname = false;

        let start = self.input.current_position();
        let (length, _) = self.input.scan_identifier(0);
        let value = self.input.consume(length);

        Token { kind: TokenKind::StringVariableName, start, value }
    }

    /// A `b` or `B` followed by a quote or by `<<<`, which the caller has checked.
    #[inline(never)]
    fn binary_prefixed(&mut self, pos: usize) -> Result<(TokenKind, usize), SyntaxError> {
        self.input.set_offset(pos);

        match self.input.as_bytes().get(pos + 1) {
            Some(b'\'') => Ok(read_literal_string(&self.input, b'\'', 1)),
            Some(b'"') => {
                if matches_literal_double_quote_string(&self.input, 1) {
                    Ok(read_literal_string(&self.input, b'"', 1))
                } else {
                    self.mode = LexerMode::DoubleQuoteString(Interpolation::None);

                    Ok((TokenKind::DoubleQuote, 2))
                }
            }
            _ => match self.document_start(pos, 1) {
                Some(found) => Ok(found),
                None => {
                    let position = self.input.position_at(pos);
                    let byte = self.input.as_bytes()[pos];
                    self.input.set_offset(pos + 1);

                    Err(SyntaxError::UnrecognizedToken(self.file_id(), byte, position))
                }
            },
        }
    }

    /// The start of a heredoc or nowdoc whose `<<<` is `prefix` bytes after `pos` (the `b` of `b<<<`),
    /// which switches the lexer to its body. `None` if the line is not the start of a document.
    #[inline(never)]
    fn document_start(&mut self, pos: usize, prefix: usize) -> Option<(TokenKind, usize)> {
        self.input.set_offset(pos);

        let input = &self.input;
        if !matches!(input.as_bytes().get(pos + prefix..pos + prefix + 3), Some(b"<<<")) {
            return None;
        }

        let (kind, length, label) = if matches_start_of_heredoc_document(input, prefix) {
            let (length, whitespaces, label_length) = read_start_of_heredoc_document(input, false, prefix);

            (DocumentKind::Heredoc, length, input.peek(3 + prefix + whitespaces, label_length))
        } else if matches_start_of_double_quote_heredoc_document(input, prefix) {
            let (length, whitespaces, label_length) = read_start_of_heredoc_document(input, true, prefix);

            (DocumentKind::Heredoc, length, input.peek(4 + prefix + whitespaces, label_length))
        } else if matches_start_of_nowdoc_document(input, prefix) {
            let (length, whitespaces, label_length) = read_start_of_nowdoc_document(input, prefix);

            (DocumentKind::Nowdoc, length, input.peek(4 + prefix + whitespaces, label_length))
        } else {
            return None;
        };

        let interpolated = matches!(kind, DocumentKind::Heredoc);
        let indent = read_document_indentation(input, pos + length, label, interpolated);

        self.mode = LexerMode::DocumentString(kind, label, indent, Interpolation::None);

        Some((TokenKind::DocumentStart(kind), length))
    }

    /// A `/* ... */` comment at `pos`, which has at least three bytes left.
    #[inline(never)]
    fn multi_line_comment(&mut self, pos: usize) -> Result<(TokenKind, usize), SyntaxError> {
        let bytes = self.input.as_bytes();
        let remaining = &bytes[pos + 2..];

        match scan_multi_line_comment(remaining) {
            Some(length) => {
                let is_docblock = remaining[0] == b'*' && length > 2;

                Ok((if is_docblock { TokenKind::DocBlockComment } else { TokenKind::MultiLineComment }, length + 2))
            }
            None => {
                self.input.set_offset(bytes.len());

                Err(SyntaxError::UnexpectedEndOfFile(self.file_id(), self.input.current_position()))
            }
        }
    }

    /// A cast at `pos`, or the parenthesis alone if none of `casts` matches.
    #[inline(never)]
    fn cast(&mut self, pos: usize, casts: &[(&[u8], TokenKind)]) -> (TokenKind, usize) {
        self.input.set_offset(pos);

        for &(word, kind) in casts {
            if let Some(length) = self.input.match_sequence_ignore_whitespace(word, true) {
                return (kind, length);
            }
        }

        (TokenKind::LeftParenthesis, 1)
    }

    /// An identifier at `pos` that goes on past `end` as a qualified name: `end` is at a `\` followed by
    /// the start of another identifier.
    #[inline(never)]
    fn qualified_identifier(&self, pos: usize, end: usize) -> (TokenKind, usize) {
        let bytes = self.input.as_bytes();
        let mut length = end - pos;
        let mut slashes = 0;
        let mut last_was_slash = false;

        loop {
            match bytes.get(pos + length) {
                Some(b'a'..=b'z' | b'A'..=b'Z' | b'_' | 0x80..=0xFF) if last_was_slash => {
                    length += 1;
                    last_was_slash = false;
                }
                Some(b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | 0x80..=0xFF) if !last_was_slash => {
                    length += 1;
                }
                Some(b'\\') if !self.interpolating || self.brace_interpolating => {
                    if last_was_slash {
                        length -= 1;
                        slashes -= 1;
                        last_was_slash = false;
                        break;
                    }

                    length += 1;
                    slashes += 1;
                    last_was_slash = true;
                }
                _ => break,
            }
        }

        if last_was_slash {
            length -= 1;
            slashes -= 1;
        }

        (if slashes > 0 { TokenKind::QualifiedIdentifier } else { TokenKind::Identifier }, length)
    }

    /// A `\Name\Other` at `pos`, whose byte after the first `\` starts an identifier.
    #[inline(never)]
    fn fully_qualified_identifier(&mut self, pos: usize) -> (TokenKind, usize) {
        self.input.set_offset(pos);

        let mut length = 1;
        loop {
            let (ident_len, ends_with_ns) = self.input.scan_identifier(length);
            length += ident_len;
            if ends_with_ns {
                length += 1; // Include the backslash
            } else {
                break;
            }
        }

        (TokenKind::FullyQualifiedIdentifier, length)
    }

    /// A number at `pos`: an integer or a float, in any base, or an array offset inside a string.
    #[inline(never)]
    fn number(&mut self, pos: usize) -> Result<(TokenKind, usize), SyntaxError> {
        self.input.set_offset(pos);

        if self.var_offset_depth > 0 {
            let mut length = 1;
            let base = match self.input.read(2) {
                [b'0', b'x' | b'X'] => {
                    length = 2;
                    16
                }
                [b'0', b'b' | b'B'] => {
                    length = 2;
                    2
                }
                [b'0', b'o' | b'O'] => {
                    length = 2;
                    8
                }
                _ => 10,
            };

            return Ok((TokenKind::OffsetNumber, read_digits_of_base(&self.input, length, base)));
        }

        let mut length = 1;

        let (base, kind): (u8, NumberKind) = match self.input.read(3) {
            start_of_binary_number!() => {
                length += 1;

                (2, NumberKind::Integer)
            }
            start_of_octal_number!() => {
                length += 1;

                (8, NumberKind::Integer)
            }
            start_of_hexadecimal_number!() => {
                length += 1;

                (16, NumberKind::Integer)
            }
            start_of_octal_or_float_number!() => (10, NumberKind::OctalOrFloat),
            start_of_float_number!() => (10, NumberKind::Float),
            _ => (10, NumberKind::IntegerOrFloat),
        };

        if kind != NumberKind::Float {
            length = read_digits_of_base(&self.input, length, base);

            if kind == NumberKind::Integer {
                return Ok((TokenKind::LiteralInteger, length));
            }
        }

        let is_float = matches!(self.input.peek(length, 3), float_separator!());

        if !is_float {
            if kind == NumberKind::OctalOrFloat
                && let Some(invalid_idx) = (1..length).find(|&i| matches!(self.input.peek(i, 1), [b'8' | b'9']))
            {
                let invalid_byte = self.input.peek(invalid_idx, 1)[0];
                let invalid_position = self.input.position_at(pos + invalid_idx);
                self.input.consume(length);

                return Err(SyntaxError::UnexpectedToken(self.file_id(), invalid_byte, invalid_position));
            }

            return Ok((TokenKind::LiteralInteger, length));
        }

        if let [b'.'] = self.input.peek(length, 1) {
            length += 1;
            length = read_digits_of_base(&self.input, length, 10);
        }

        if let float_exponent!() = self.input.peek(length, 1) {
            // Only include exponent if there are digits after it
            let mut exp_length = length + 1;
            if let number_sign!() = self.input.peek(exp_length, 1) {
                exp_length += 1;
            }
            let after_exp = read_digits_of_base(&self.input, exp_length, 10);
            if after_exp > exp_length {
                // There are digits after the exponent marker
                length = after_exp;
            }
        }

        Ok((TokenKind::LiteralFloat, length))
    }

    /// A float like `.5` or `.5e3` at `pos`, which has a digit after the dot.
    #[inline(never)]
    fn float_without_integer_part(&mut self, pos: usize) -> (TokenKind, usize) {
        self.input.set_offset(pos);

        let mut length = read_digits_of_base(&self.input, 2, 10);
        if let float_exponent!() = self.input.peek(length, 1) {
            let mut exp_length = length + 1;
            if let number_sign!() = self.input.peek(exp_length, 1) {
                exp_length += 1;
            }

            let after_exp = read_digits_of_base(&self.input, exp_length, 10);
            if after_exp > exp_length {
                length = after_exp;
            }
        }

        (TokenKind::LiteralFloat, length)
    }
}
