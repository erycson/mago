/// Settings for the lexer.
#[derive(Debug, Clone, Copy)]
pub struct LexerSettings {
    /// Whether to enable short open tags (`<?`).
    ///
    /// When enabled (default), `<?` is treated as a short open tag that switches to PHP scripting mode.
    /// When disabled, only `<?php` and `<?=` are recognized as valid PHP open tags.
    ///
    /// This corresponds to PHP's `short_open_tag` ini directive.
    pub enable_short_tags: bool,
}

/// Observes every significant token (no trivia) as the parser pulls it from
/// the lexer, in source order, folding what it learns into the facts.
pub type TokenHook = fn(&mut crate::token::TokenFacts, crate::token::TokenKind, &[u8]);

/// Settings for the parser.
#[derive(Debug, Clone, Copy, Default)]
pub struct ParserSettings {
    /// Settings for the lexer.
    pub lexer: LexerSettings,
    /// Called for each significant token; the result lands in `Program::token_facts`.
    pub token_hook: Option<TokenHook>,
}

impl Default for LexerSettings {
    fn default() -> Self {
        Self { enable_short_tags: true }
    }
}
