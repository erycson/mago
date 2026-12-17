use crate::token::TokenKind;

/// The cast operators whose type word starts with `first`, which is lowercase.
///
/// An input matches at most one of the casts: the word and the closing parenthesis tell them apart.
pub const fn casts_starting_with(first: u8) -> &'static [(&'static [u8], TokenKind)] {
    match first {
        b'i' => &[(b"(int)", TokenKind::IntCast), (b"(integer)", TokenKind::IntegerCast)],
        b'd' => &[(b"(double)", TokenKind::DoubleCast)],
        b'f' => &[(b"(float)", TokenKind::FloatCast)],
        b'r' => &[(b"(real)", TokenKind::RealCast)],
        b'b' => &[
            (b"(bool)", TokenKind::BoolCast),
            (b"(boolean)", TokenKind::BooleanCast),
            (b"(binary)", TokenKind::BinaryCast),
        ],
        b's' => &[(b"(string)", TokenKind::StringCast)],
        b'a' => &[(b"(array)", TokenKind::ArrayCast)],
        b'o' => &[(b"(object)", TokenKind::ObjectCast)],
        b'u' => &[(b"(unset)", TokenKind::UnsetCast)],
        b'v' => &[(b"(void)", TokenKind::VoidCast)],
        _ => &[],
    }
}
