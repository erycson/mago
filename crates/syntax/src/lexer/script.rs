//! The scanner of the script mode, the one almost every token of a PHP file is lexed in.
//!
//! It dispatches on the first byte of the token, as the re2c scanner of the Zend engine does. The
//! punctuation, the variables and the operators are finished in `advance_script`; every other class
//! of token is scanned by its own function, which `advance_script` calls last and which returns the
//! finished token itself. That keeps `advance_script` free of calls that return to it, so it needs no
//! saved registers and no stack frame.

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
use mago_syntax_core::utils::identifier_part_end;
use mago_syntax_core::utils::read_digits_of_base;

use crate::error::SyntaxError;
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

type Scanned<'input> = Option<Result<Token<'input>, SyntaxError>>;

/// Returns the offset one past the last byte of the identifier that starts at `first`, whose first byte
/// the caller has already checked.
#[inline(always)]
fn identifier_end(bytes: &[u8], first: usize) -> usize {
    identifier_part_end(bytes, first + 1)
}

/// The byte at `index`, or 0 past the end: no operator has a 0 in it.
#[inline(always)]
fn byte_at(bytes: &[u8], index: usize) -> u8 {
    bytes.get(index).copied().unwrap_or(0)
}

/// The offset of the first byte at or after `from` that is not a space or a tab: the only blanks the PHP
/// scanner allows in a cast.
#[inline(always)]
fn blanks_end(bytes: &[u8], from: usize) -> usize {
    from + bytes.iter().skip(from).take_while(|&&byte| byte == b' ' || byte == b'\t').count()
}

/// The length of the cast `word` (such as `(int)`) that starts at `pos`, or `None` if the input is not that
/// cast: spaces and tabs may go between the parentheses and the type word, never inside it.
fn cast_length(bytes: &[u8], pos: usize, word: &[u8]) -> Option<usize> {
    let name = word.get(1..word.len().saturating_sub(1))?;
    let start = blanks_end(bytes, pos + 1);
    let end = start + name.len();
    if !bytes.get(start..end)?.eq_ignore_ascii_case(name) {
        return None;
    }

    let close = blanks_end(bytes, end);
    (bytes.get(close) == Some(&b')')).then_some(close + 1 - pos)
}

impl<'input> Lexer<'input> {
    /// Scans the next token of the script mode. The caller has checked that the input is not at its end.
    #[inline(never)]
    pub(super) fn advance_script(&mut self) -> Scanned<'input> {
        if self.expect_string_varname {
            return self.string_variable_name();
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
        let at = |i: usize| byte_at(bytes, pos + i);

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
            start_of_identifier!() => return self.word(pos, first),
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
                (b'0'..=b'9', _) if self.var_offset_depth == 0 => return self.float_without_integer_part(pos),
                _ => (TokenKind::Dot, 1),
            },
            b'<' => match (at(1), at(2)) {
                (b'=', b'>') => (TokenKind::LessThanEqualGreaterThan, 3),
                (b'<', b'=') => (TokenKind::LeftShiftEqual, 3),
                (b'<', b'<') => return self.document_start_or_left_shift(pos),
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
                _ => return self.slash_or_comment(pos),
            },
            b'#' => match at(1) {
                b'[' => (TokenKind::HashLeftBracket, 2),
                _ => return self.hash_comment(pos),
            },
            b'`' => {
                self.mode = LexerMode::ShellExecuteString(Interpolation::None);

                (TokenKind::Backtick, 1)
            }
            b'\'' | b'"' => return self.quoted_string(pos, first),
            b'(' => {
                // A cast is the parenthesis, a type word and the closing parenthesis, with spaces and tabs around the word.
                let next = blanks_end(bytes, pos + 1);

                let casts = casts_starting_with(bytes.get(next).map_or(0, |byte| byte | 0x20));
                if casts.is_empty() {
                    (TokenKind::LeftParenthesis, 1)
                } else {
                    return self.cast(pos, casts);
                }
            }
            b'\\' => return self.backslash(pos),
            b'0'..=b'9' => return self.number(pos),
            _ => return self.unrecognized(pos, first),
        };

        self.token_at(kind, pos, length)
    }

    /// The token of `kind` that is `length` bytes long at `pos`, with the cursor moved past it.
    #[inline]
    fn token_at(&mut self, kind: TokenKind, pos: usize, length: usize) -> Scanned<'input> {
        let bytes = self.input.as_bytes();

        // The end of a token that has no more bytes than the input has left.
        self.input.set_offset(pos + length);
        let end = self.input.current_offset();

        // SAFETY: `pos` is the offset of a byte of the input and `length >= 1`, so `pos < end <= len`.
        let value = unsafe { bytes.get_unchecked(pos..end) };

        Some(Ok(Token { kind, start: self.input.position_at(pos), value }))
    }

    /// The name of a `${name}` variable: the lexer expects it right after the `${`.
    #[inline(never)]
    fn string_variable_name(&mut self) -> Scanned<'input> {
        self.expect_string_varname = false;

        let start = self.input.current_position();
        let (length, _) = self.input.scan_identifier(0);
        let value = self.input.consume(length);

        Some(Ok(Token { kind: TokenKind::StringVariableName, start, value }))
    }

    /// An identifier, a keyword or a qualified name that starts with `first` at `pos`.
    #[inline(never)]
    fn word(&mut self, pos: usize, first: u8) -> Scanned<'input> {
        let bytes = self.input.as_bytes();
        let end = identifier_end(bytes, pos);

        if self.var_offset_depth > 0 {
            return self.token_at(TokenKind::OffsetString, pos, end - pos);
        }

        if matches!(first, b'b' | b'B')
            && !self.interpolating
            && matches!(
                (byte_at(bytes, pos + 1), byte_at(bytes, pos + 2), byte_at(bytes, pos + 3)),
                (b'\'' | b'"', _, _) | (b'<', b'<', b'<')
            )
        {
            return self.binary_prefixed(pos);
        }

        if bytes.get(end) == Some(&b'\\') && matches!(byte_at(bytes, end + 1), start_of_identifier!()) {
            return self.qualified_identifier(pos, end);
        }

        // SAFETY: `pos < end <= len`, because `identifier_end` stays inside the input.
        let word = unsafe { bytes.get_unchecked(pos..end) };
        let has_set_suffix = || bytes.get(end..end + 5).is_some_and(|rest| rest.eq_ignore_ascii_case(b"(set)"));

        let (kind, length) = match lookup_keyword(word) {
            None => (TokenKind::Identifier, end - pos),
            Some(TokenKind::Public) if has_set_suffix() => (TokenKind::PublicSet, end - pos + 5),
            Some(TokenKind::Private) if has_set_suffix() => (TokenKind::PrivateSet, end - pos + 5),
            Some(TokenKind::Protected) if has_set_suffix() => (TokenKind::ProtectedSet, end - pos + 5),
            Some(TokenKind::HaltCompiler) => {
                self.mode = LexerMode::Halt(HaltStage::LookingForLeftParenthesis);

                (TokenKind::HaltCompiler, end - pos)
            }
            Some(keyword) => (keyword, end - pos),
        };

        self.token_at(kind, pos, length)
    }

    /// A `b` or `B` followed by a quote or by `<<<`, which the caller has checked.
    #[inline(never)]
    fn binary_prefixed(&mut self, pos: usize) -> Scanned<'input> {
        self.input.set_offset(pos);

        match self.input.as_bytes().get(pos + 1) {
            Some(b'\'') => {
                let (kind, length) = read_literal_string(&self.input, b'\'', 1);

                self.token_at(kind, pos, length)
            }
            Some(b'"') => {
                if matches_literal_double_quote_string(&self.input, 1) {
                    let (kind, length) = read_literal_string(&self.input, b'"', 1);

                    self.token_at(kind, pos, length)
                } else {
                    self.mode = LexerMode::DoubleQuoteString(Interpolation::None);

                    self.token_at(TokenKind::DoubleQuote, pos, 2)
                }
            }
            _ => match self.document_start(pos, 1) {
                Some((kind, length)) => self.token_at(kind, pos, length),
                None => self.unrecognized(pos, self.input.as_bytes()[pos]),
            },
        }
    }

    /// A `'...'` string, or a `"..."` string that has no interpolation, or the `"` that opens one that has.
    #[inline(never)]
    fn quoted_string(&mut self, pos: usize, quote: u8) -> Scanned<'input> {
        self.input.set_offset(pos);

        if quote == b'"' && !matches_literal_double_quote_string(&self.input, 0) {
            self.mode = LexerMode::DoubleQuoteString(Interpolation::None);

            return self.token_at(TokenKind::DoubleQuote, pos, 1);
        }

        let (kind, length) = read_literal_string(&self.input, quote, 0);

        self.token_at(kind, pos, length)
    }

    /// The `<<` at `pos` that is followed by a third `<`: the start of a heredoc or nowdoc if the line is
    /// one, a left shift if not.
    #[inline(never)]
    fn document_start_or_left_shift(&mut self, pos: usize) -> Scanned<'input> {
        let (kind, length) = self.document_start(pos, 0).unwrap_or((TokenKind::LeftShift, 2));

        self.token_at(kind, pos, length)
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

    /// The `/` at `pos` that is not a `/=`: a `//` or `/* ... */` comment, or the slash.
    #[inline(never)]
    fn slash_or_comment(&mut self, pos: usize) -> Scanned<'input> {
        let bytes = self.input.as_bytes();

        match byte_at(bytes, pos + 1) {
            b'/' => {
                let comment = scan_single_line_comment(bytes.get(pos + 2..).unwrap_or(&[]));

                self.token_at(TokenKind::SingleLineComment, pos, 2 + comment)
            }
            // A comment opener needs a third byte: at the very end `/*` is a slash and an asterisk.
            b'*' if pos + 2 < bytes.len() => {
                let remaining = &bytes[pos + 2..];

                match scan_multi_line_comment(remaining) {
                    Some(length) => {
                        let is_docblock = remaining[0] == b'*' && length > 2;
                        let kind = if is_docblock { TokenKind::DocBlockComment } else { TokenKind::MultiLineComment };

                        self.token_at(kind, pos, length + 2)
                    }
                    None => {
                        self.input.set_offset(bytes.len());

                        Some(Err(SyntaxError::UnexpectedEndOfFile(self.file_id(), self.input.current_position())))
                    }
                }
            }
            _ => self.token_at(TokenKind::Slash, pos, 1),
        }
    }

    /// A `#` comment at `pos`, which is not the `#[` of an attribute.
    #[inline(never)]
    fn hash_comment(&mut self, pos: usize) -> Scanned<'input> {
        let comment = scan_single_line_comment(self.input.as_bytes().get(pos + 1..).unwrap_or(&[]));

        self.token_at(TokenKind::HashComment, pos, 1 + comment)
    }

    /// A cast at `pos`, or the parenthesis alone if none of `casts` matches.
    #[inline(never)]
    fn cast(&mut self, pos: usize, casts: &[(&[u8], TokenKind)]) -> Scanned<'input> {
        let bytes = self.input.as_bytes();

        for &(word, kind) in casts {
            if let Some(length) = cast_length(bytes, pos, word) {
                return self.token_at(kind, pos, length);
            }
        }

        self.token_at(TokenKind::LeftParenthesis, pos, 1)
    }

    /// An identifier at `pos` that goes on past `end` as a qualified name: `end` is at a `\` followed by
    /// the start of another identifier.
    fn qualified_identifier(&mut self, pos: usize, end: usize) -> Scanned<'input> {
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

        let kind = if slashes > 0 { TokenKind::QualifiedIdentifier } else { TokenKind::Identifier };

        self.token_at(kind, pos, length)
    }

    /// A `\Name\Other` at `pos`, or the lone `\`.
    #[inline(never)]
    fn backslash(&mut self, pos: usize) -> Scanned<'input> {
        if !matches!(byte_at(self.input.as_bytes(), pos + 1), start_of_identifier!()) {
            return self.token_at(TokenKind::NamespaceSeparator, pos, 1);
        }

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

        self.token_at(TokenKind::FullyQualifiedIdentifier, pos, length)
    }

    /// A number at `pos`: an integer or a float, in any base, or an array offset inside a string.
    #[inline(never)]
    fn number(&mut self, pos: usize) -> Scanned<'input> {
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

            let length = read_digits_of_base(&self.input, length, base);

            return self.token_at(TokenKind::OffsetNumber, pos, length);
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
                return self.token_at(TokenKind::LiteralInteger, pos, length);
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

                return Some(Err(SyntaxError::UnexpectedToken(self.file_id(), invalid_byte, invalid_position)));
            }

            return self.token_at(TokenKind::LiteralInteger, pos, length);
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

        self.token_at(TokenKind::LiteralFloat, pos, length)
    }

    /// A float like `.5` or `.5e3` at `pos`, which has a digit after the dot.
    #[inline(never)]
    fn float_without_integer_part(&mut self, pos: usize) -> Scanned<'input> {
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

        self.token_at(TokenKind::LiteralFloat, pos, length)
    }

    /// A byte at `pos` that starts no token.
    #[cold]
    fn unrecognized(&mut self, pos: usize, byte: u8) -> Scanned<'input> {
        let position = self.input.position_at(pos);
        self.input.set_offset(pos + 1);

        Some(Err(SyntaxError::UnrecognizedToken(self.file_id(), byte, position)))
    }
}
