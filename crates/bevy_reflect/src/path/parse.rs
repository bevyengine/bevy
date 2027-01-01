use alloc::{borrow::Cow, string::String, vec::Vec};
use core::{
    fmt::{self, Write},
    num::ParseIntError,
};
use derive_more::derive::From;
use thiserror::Error;

use super::{Access, OffsetAccess, ReflectPathError};

/// Maximum number of decimal digits guaranteed not to overflow `usize`.
/// `usize::MAX.ilog10()` is 19 on 64-bit targets and 9 on 32-bit targets.
const MAX_SAFE_DIGITS: usize = usize::MAX.ilog10() as usize;

/// An error that occurs when parsing reflect path strings.
#[derive(Debug, PartialEq, Eq, Error)]
#[error(transparent)]
pub struct ParseError<'a>(Error<'a>);

/// A parse error for a path string.
#[derive(Debug, PartialEq, Eq, Error, From)]
enum Error<'a> {
    #[error("expected an identifier, but reached end of path string")]
    NoIdent,

    #[error("expected an identifier, got '{0}' instead")]
    ExpectedIdent(Token<'a>),

    #[error("failed to parse index as integer: {0}")]
    #[from(ParseIntError)]
    InvalidIndex(ParseIntError),

    #[error("a '[' wasn't closed, reached end of path string before finding a ']'")]
    Unclosed,

    #[error("a '[' wasn't closed properly, got '{0}' instead")]
    BadClose(Token<'a>),

    #[error("a ']' was found before an opening '['")]
    CloseBeforeOpen,

    #[error("a '\"' wasn't closed, reached end of path string before finding a closing '\"'")]
    UnclosedQuote,

    #[error("invalid escape in key, only '\\\"' and '\\\\' are supported")]
    InvalidEscape,
}

/// Strategy determining whether parsed string slices stay borrowed (`Access<'a>`)
/// or are converted directly to owned `String`s (`Access<'static>`).
trait AccessMode<'a> {
    type Access;

    fn field(slice: &'a str) -> Self::Access;
    fn key(slice: &'a str) -> Self::Access;
    fn from_static(access: Access<'static>) -> Self::Access;
}

struct Borrowed;
impl<'a> AccessMode<'a> for Borrowed {
    type Access = Access<'a>;

    #[inline]
    fn field(slice: &'a str) -> Self::Access {
        Access::Field(Cow::Borrowed(slice))
    }

    #[inline]
    fn key(slice: &'a str) -> Self::Access {
        Access::Key(Cow::Borrowed(slice))
    }

    #[inline]
    fn from_static(access: Access<'static>) -> Self::Access {
        access
    }
}

struct Owned;
impl<'a> AccessMode<'a> for Owned {
    type Access = Access<'static>;

    #[inline]
    fn field(slice: &'a str) -> Self::Access {
        Access::Field(Cow::Owned(String::from(slice)))
    }

    #[inline]
    fn key(slice: &'a str) -> Self::Access {
        Access::Key(Cow::Owned(String::from(slice)))
    }

    #[inline]
    fn from_static(access: Access<'static>) -> Self::Access {
        access
    }
}

enum FieldOrIndex<'a> {
    Field(&'a str),
    TupleIndex(usize),
}

impl<'a> FieldOrIndex<'a> {
    #[inline]
    fn into_access<S: AccessMode<'a>>(self) -> S::Access {
        match self {
            Self::Field(field) => S::field(field),
            Self::TupleIndex(index) => S::from_static(Access::TupleIndex(index)),
        }
    }
}

#[inline]
const fn is_symbol(byte: u8) -> bool {
    matches!(byte, b'.' | b'#' | b'[' | b']')
}

#[inline]
fn find_symbol(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&b| is_symbol(b))
        .unwrap_or(bytes.len())
}

#[inline]
fn find_quote_or_backslash(bytes: &[u8]) -> Option<(usize, u8)> {
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(b, b'"' | b'\\') {
            return Some((i, b));
        }
    }
    None
}

/// Parses a leading run of up to [`MAX_SAFE_DIGITS`] ASCII digits starting at `bytes[0]`,
/// returning `(parsed_value, bytes_consumed)`.
///
/// Caller must ensure `bytes` is non-empty and `first == bytes[0]` is an ASCII digit.
#[inline]
fn parse_digits_prefix(first: u8, bytes: &[u8]) -> (usize, usize) {
    let mut value = (first - b'0') as usize;
    let mut i = 1;
    let limit = bytes.len().min(MAX_SAFE_DIGITS);
    while i < limit {
        let digit = bytes[i].wrapping_sub(b'0');
        if digit >= 10 {
            break;
        }
        value = value * 10 + digit as usize;
        i += 1;
    }
    (value, i)
}

#[cold]
#[inline(never)]
fn make_parse_error<'a>(
    offset: usize,
    path: &'a str,
    error: ParseError<'a>,
) -> ReflectPathError<'a> {
    ReflectPathError::ParseError {
        offset,
        path,
        error,
    }
}

pub(super) struct PathParser<'a> {
    path: &'a str,
    remaining: &'a str,
}

impl<'a> PathParser<'a> {
    #[inline]
    pub(super) fn new(path: &'a str) -> Self {
        PathParser {
            path,
            remaining: path,
        }
    }

    pub(super) fn parse_owned(path: &'a str) -> Result<Vec<OffsetAccess>, ReflectPathError<'a>> {
        Self::parse_vec::<Owned>(path)
    }

    fn parse_vec<S: AccessMode<'a, Access = Access<'static>>>(
        path: &'a str,
    ) -> Result<Vec<OffsetAccess>, ReflectPathError<'a>> {
        let mut parser = Self::new(path);
        let mut parts = Vec::new();
        while let Some(res) = parser.next_access::<S>() {
            match res {
                Ok((access, offset)) => parts.push(OffsetAccess {
                    access,
                    offset: Some(offset),
                }),
                Err((error, offset)) => {
                    return Err(make_parse_error(offset, path, ParseError(error)));
                }
            }
        }
        Ok(parts)
    }

    #[inline]
    pub(super) fn next_borrowed(
        &mut self,
    ) -> Option<Result<(Access<'a>, usize), (ParseError<'a>, usize)>> {
        match self.next_access::<Borrowed>()? {
            Ok(ok) => Some(Ok(ok)),
            Err((error, offset)) => Some(Err((ParseError(error), offset))),
        }
    }

    #[cold]
    #[inline(never)]
    pub(super) fn to_error(&self, offset: usize, error: ParseError<'a>) -> ReflectPathError<'a> {
        make_parse_error(offset, self.path, error)
    }

    #[inline]
    fn next_access<S: AccessMode<'a>>(
        &mut self,
    ) -> Option<Result<(S::Access, usize), (Error<'a>, usize)>> {
        let &first_byte = self.remaining.as_bytes().first()?;

        match first_byte {
            b'.' => {
                self.remaining = &self.remaining[1..];
                let offset = self.offset();
                match self.parse_dot_access::<S>() {
                    Ok(access) => Some(Ok((access, offset))),
                    Err(err) => Some(Err((err, offset))),
                }
            }
            b'#' => {
                self.remaining = &self.remaining[1..];
                let offset = self.offset();
                match self.parse_field_index() {
                    Ok(index) => Some(Ok((S::from_static(Access::FieldIndex(index)), offset))),
                    Err(err) => Some(Err((err, offset))),
                }
            }
            b'[' => {
                self.remaining = &self.remaining[1..];
                let offset = self.offset();
                match self.parse_bracket_access::<S>() {
                    Ok(access) => Some(Ok((access, offset))),
                    Err(err) => Some(Err((err, offset))),
                }
            }
            b']' => {
                self.remaining = &self.remaining[1..];
                let offset = self.offset();
                Some(Err((Error::CloseBeforeOpen, offset)))
            }
            _ => {
                let access = self.parse_ident_access::<S>(first_byte);
                let offset = self.offset();
                Some(Ok((access, offset)))
            }
        }
    }

    fn parse_dot_access<S: AccessMode<'a>>(&mut self) -> Result<S::Access, Error<'a>> {
        let Some(&first) = self.remaining.as_bytes().first() else {
            return Err(Error::NoIdent);
        };
        if is_symbol(first) {
            return Err(self.expected_ident_error());
        }
        Ok(self.parse_ident_access::<S>(first))
    }

    fn parse_ident_access<S: AccessMode<'a>>(&mut self, first: u8) -> S::Access {
        let bytes = self.remaining.as_bytes();
        if first.is_ascii_digit() {
            let (value, i) = parse_digits_prefix(first, bytes);
            if bytes.get(i).is_none_or(|&next| is_symbol(next)) {
                self.remaining = &self.remaining[i..];
                return S::from_static(Access::TupleIndex(value));
            }
            return self.parse_field_slow().into_access::<S>();
        }
        if first == b'+' {
            return self.parse_field_slow().into_access::<S>();
        }
        let len = 1 + find_symbol(&bytes[1..]);
        let (ident, remaining) = self.remaining.split_at(len);
        self.remaining = remaining;
        S::field(ident)
    }

    fn parse_field_index(&mut self) -> Result<usize, Error<'a>> {
        let bytes = self.remaining.as_bytes();
        if let Some(&first) = bytes.first()
            && first.is_ascii_digit()
        {
            let (value, i) = parse_digits_prefix(first, bytes);
            if bytes.get(i).is_none_or(|&next| is_symbol(next)) {
                self.remaining = &self.remaining[i..];
                return Ok(value);
            }
        }
        self.parse_field_index_slow()
    }

    fn parse_bracket_access<S: AccessMode<'a>>(&mut self) -> Result<S::Access, Error<'a>> {
        let bytes = self.remaining.as_bytes();
        let Some(&first) = bytes.first() else {
            return Err(Error::NoIdent);
        };
        if first.is_ascii_digit() {
            let (value, i) = parse_digits_prefix(first, bytes);
            if bytes.get(i) == Some(&b']') {
                self.remaining = &self.remaining[i + 1..];
                return Ok(S::from_static(Access::ListIndex(value)));
            }
            return self
                .parse_list_index_slow()
                .map(|index| S::from_static(Access::ListIndex(index)));
        }
        if first == b'"' {
            self.remaining = &self.remaining[1..];
            return self.parse_key::<S>();
        }
        self.parse_list_index_slow()
            .map(|index| S::from_static(Access::ListIndex(index)))
    }

    fn parse_key<S: AccessMode<'a>>(&mut self) -> Result<S::Access, Error<'a>> {
        let bytes = self.remaining.as_bytes();
        let Some((pos, byte)) = find_quote_or_backslash(bytes) else {
            return Err(Error::UnclosedQuote);
        };
        if byte == b'"' {
            if bytes.get(pos + 1) == Some(&b']') {
                let raw = &self.remaining[..pos];
                self.remaining = &self.remaining[pos + 2..];
                return Ok(S::key(raw));
            }
            self.remaining = &self.remaining[pos + 1..];
            return Err(self.expect_close_bracket_error());
        }
        self.parse_escaped_key(pos)
            .map(|key| S::from_static(Access::Key(Cow::Owned(key))))
    }

    #[cold]
    #[inline(never)]
    fn parse_escaped_key(&mut self, first_backslash: usize) -> Result<String, Error<'a>> {
        let raw = self.remaining;
        let bytes = raw.as_bytes();
        let mut escaped = false;
        let end = first_backslash
            + bytes[first_backslash..]
                .iter()
                .position(|&byte| {
                    let is_end = !escaped && byte == b'"';
                    escaped = !escaped && byte == b'\\';
                    is_end
                })
                .ok_or(Error::UnclosedQuote)?;
        self.remaining = &raw[end + 1..];

        let mut key = String::with_capacity(end);
        key.push_str(&raw[..first_backslash]);

        let mut chars = raw[first_backslash..end].chars();
        while let Some(c) = chars.next() {
            key.push(match c {
                '\\' => match chars.next() {
                    Some(c @ ('"' | '\\')) => c,
                    _ => return Err(Error::InvalidEscape),
                },
                c => c,
            });
        }

        if self.remaining.as_bytes().first() == Some(&b']') {
            self.remaining = &self.remaining[1..];
            Ok(key)
        } else {
            Err(self.expect_close_bracket_error())
        }
    }

    #[cold]
    #[inline(never)]
    fn parse_field_slow(&mut self) -> FieldOrIndex<'a> {
        let bytes = self.remaining.as_bytes();
        let len = 1 + find_symbol(&bytes[1..]);
        let (ident, remaining) = self.remaining.split_at(len);
        self.remaining = remaining;
        match ident.parse() {
            Ok(index) => FieldOrIndex::TupleIndex(index),
            Err(_) => FieldOrIndex::Field(ident),
        }
    }

    #[cold]
    #[inline(never)]
    fn parse_field_index_slow(&mut self) -> Result<usize, Error<'a>> {
        Ok(self.next_ident()?.0.parse()?)
    }

    #[cold]
    #[inline(never)]
    fn parse_list_index_slow(&mut self) -> Result<usize, Error<'a>> {
        let index = self.next_ident()?.0.parse()?;
        match self.next_token() {
            Some(Token::CloseBracket) => Ok(index),
            Some(other) => Err(Error::BadClose(other)),
            None => Err(Error::Unclosed),
        }
    }

    #[cold]
    #[inline(never)]
    fn expected_ident_error(&mut self) -> Error<'a> {
        match self.next_token() {
            Some(other) => Error::ExpectedIdent(other),
            None => Error::NoIdent,
        }
    }

    #[cold]
    #[inline(never)]
    fn expect_close_bracket_error(&mut self) -> Error<'a> {
        match self.next_token() {
            Some(other) => Error::BadClose(other),
            None => Error::Unclosed,
        }
    }

    #[cold]
    fn next_token(&mut self) -> Option<Token<'a>> {
        let bytes = self.remaining.as_bytes();
        let &first_byte = bytes.first()?;

        if let Some(token) = Token::symbol_from_byte(first_byte) {
            self.remaining = &self.remaining[1..];
            return Some(token);
        }
        let ident_len = 1 + find_symbol(&bytes[1..]);
        let (ident, remaining) = self.remaining.split_at(ident_len);
        self.remaining = remaining;
        Some(Token::Ident(Ident(ident)))
    }

    #[cold]
    fn next_ident(&mut self) -> Result<Ident<'a>, Error<'a>> {
        match self.next_token() {
            Some(Token::Ident(ident)) => Ok(ident),
            Some(other) => Err(Error::ExpectedIdent(other)),
            None => Err(Error::NoIdent),
        }
    }

    #[inline]
    fn offset(&self) -> usize {
        self.path.len() - self.remaining.len()
    }
}

impl PathParser<'static> {
    pub(super) fn parse_static(
        path: &'static str,
    ) -> Result<Vec<OffsetAccess>, ReflectPathError<'static>> {
        Self::parse_vec::<Borrowed>(path)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Ident<'a>(&'a str);

#[derive(Debug, PartialEq, Eq)]
#[repr(u8)]
enum Token<'a> {
    Dot = b'.',
    Pound = b'#',
    OpenBracket = b'[',
    CloseBracket = b']',
    Ident(Ident<'a>),
}

impl fmt::Display for Token<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::Dot => f.write_char('.'),
            Token::Pound => f.write_char('#'),
            Token::OpenBracket => f.write_char('['),
            Token::CloseBracket => f.write_char(']'),
            Token::Ident(ident) => f.write_str(ident.0),
        }
    }
}

impl<'a> Token<'a> {
    fn symbol_from_byte(byte: u8) -> Option<Self> {
        match byte {
            b'.' => Some(Self::Dot),
            b'#' => Some(Self::Pound),
            b'[' => Some(Self::OpenBracket),
            b']' => Some(Self::CloseBracket),
            _ => None,
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::path::ParsedPath;
    use alloc::{format, string::ToString, vec};

    fn offset(access: Access<'static>, offset: usize) -> OffsetAccess {
        OffsetAccess {
            access,
            offset: Some(offset),
        }
    }

    #[test]
    fn parse_invalid() {
        assert_eq!(
            ParsedPath::parse_static("x.."),
            Err(ReflectPathError::ParseError {
                error: ParseError(Error::ExpectedIdent(Token::Dot)),
                offset: 2,
                path: "x..",
            }),
        );
        assert!(matches!(
            ParsedPath::parse_static("y[badindex]"),
            Err(ReflectPathError::ParseError {
                error: ParseError(Error::InvalidIndex(_)),
                offset: 2,
                path: "y[badindex]",
            }),
        ));
    }

    #[test]
    fn parse_invalid_exact_errors_and_offsets() {
        let cases = [
            (".", 1, Error::NoIdent),
            ("#", 1, Error::NoIdent),
            ("[", 1, Error::NoIdent),
            ("x.", 2, Error::NoIdent),
            ("x.#", 2, Error::ExpectedIdent(Token::Pound)),
            ("x.[", 2, Error::ExpectedIdent(Token::OpenBracket)),
            ("x.]", 2, Error::ExpectedIdent(Token::CloseBracket)),
            ("#.", 1, Error::ExpectedIdent(Token::Dot)),
            ("[]", 1, Error::ExpectedIdent(Token::CloseBracket)),
            ("]", 1, Error::CloseBeforeOpen),
            ("x]", 2, Error::CloseBeforeOpen),
            ("x[0]]", 5, Error::CloseBeforeOpen),
            ("y[0", 2, Error::Unclosed),
            ("y[0.1]", 2, Error::BadClose(Token::Dot)),
            ("y[0[1]]", 2, Error::BadClose(Token::OpenBracket)),
            (r#"m["abc]"#, 2, Error::UnclosedQuote),
            (r#"m[""#, 2, Error::UnclosedQuote),
            (r#"m["\"]"#, 2, Error::UnclosedQuote),
            (r#"m["a\n"#, 2, Error::UnclosedQuote),
            (r#"m["a\n"]"#, 2, Error::InvalidEscape),
            (r#"m["a\n"bad]"#, 2, Error::InvalidEscape),
            ("m[\"a\\\u{e9}\"]", 2, Error::InvalidEscape),
            (r#"m["abc""#, 2, Error::Unclosed),
            (
                r#"m["abc"def]"#,
                2,
                Error::BadClose(Token::Ident(Ident("def"))),
            ),
            (r#"m["a\"b""#, 2, Error::Unclosed),
            (
                r#"m["a\"b"def]"#,
                2,
                Error::BadClose(Token::Ident(Ident("def"))),
            ),
            (
                r#"m[""def]"#,
                2,
                Error::BadClose(Token::Ident(Ident("def"))),
            ),
            (r#"m["""#, 2, Error::Unclosed),
            // "łørđ" is 7 UTF-8 bytes; '[' is at byte 7, so offset after '[' is 8.
            ("łørđ[", 8, Error::NoIdent),
        ];

        for (path, expected_offset, expected_error) in cases {
            assert_eq!(
                ParsedPath::parse(path),
                Err(ReflectPathError::ParseError {
                    offset: expected_offset,
                    path,
                    error: ParseError(expected_error),
                }),
                "unexpected error for path {path:?}"
            );
        }

        // Invalid index variants (digit-prefixed non-numeric and integer overflow).
        for &(path, expected_offset) in &[("y[12bad]", 2), ("y#12bad", 2), ("y#bad", 2)] {
            assert!(
                matches!(
                    ParsedPath::parse(path),
                    Err(ReflectPathError::ParseError {
                        error: ParseError(Error::InvalidIndex(_)),
                        offset,
                        path: err_path,
                    }) if offset == expected_offset && err_path == path
                ),
                "expected InvalidIndex for {path:?}"
            );
        }

        let overflow_list = format!("[{}0]", usize::MAX);
        assert!(matches!(
            ParsedPath::parse(&overflow_list),
            Err(ReflectPathError::ParseError {
                error: ParseError(Error::InvalidIndex(_)),
                offset: 1,
                ..
            })
        ));

        let overflow_field_idx = format!("#{}0", usize::MAX);
        assert!(matches!(
            ParsedPath::parse(&overflow_field_idx),
            Err(ReflectPathError::ParseError {
                error: ParseError(Error::InvalidIndex(_)),
                offset: 1,
                ..
            })
        ));
    }

    #[test]
    fn parse_keys() {
        // Empty key
        let empty_key = ParsedPath::parse_static(r#"[""]"#).unwrap();
        assert_eq!(empty_key.0, vec![offset(Access::Key(Cow::Borrowed("")), 1)]);
        assert!(matches!(
            &empty_key.0[0].access,
            Access::Key(Cow::Borrowed(s)) if s.is_empty()
        ));
        let empty_key_owned = ParsedPath::parse(r#"[""]"#).unwrap();
        assert_eq!(empty_key_owned, empty_key);
        assert!(matches!(
            &empty_key_owned.0[0].access,
            Access::Key(Cow::Owned(s)) if s.is_empty()
        ));

        // Unescaped keys of varied lengths, including uppercase, digits, spaces,
        // embedded path symbols, and multi-byte UTF-8.
        for key in [
            "a",
            "42",
            "-1",
            "1234567",
            "12345678",
            "123456789",
            "abcdefgh",
            "abcdefghi",
            "ABCDEFGHIJKLMNOP",
            "a.b#c[d]e^f_g h-i",
            "東京大阪京都名古屋",
            "0123456789abcdef0123456789abcdefX",
        ] {
            let path_str = format!("[\"{key}\"]");
            let parsed = ParsedPath::parse(&path_str).unwrap();
            assert_eq!(parsed.0, vec![offset(Access::Key(key.into()), 1)]);
            assert_eq!(parsed, ParsedPath::parse(&parsed.to_string()).unwrap());
        }

        // Escaped keys: standalone escapes, trailing backslash, long unescaped prefix
        // before the first backslash, and multi-byte UTF-8.
        for (raw_path, expected_key) in [
            (r#"["\""]"#, "\""),
            (r#"["\\"]"#, "\\"),
            (r#"["abc\\"]"#, "abc\\"),
            (r#"["\\\""]"#, "\\\""),
            (
                r#"["abcdefghij\"klmnop\\qrst"]"#,
                "abcdefghij\"klmnop\\qrst",
            ),
            (r#"["東京\"大阪\\京都"]"#, "東京\"大阪\\京都"),
        ] {
            let parsed_owned = ParsedPath::parse(raw_path).unwrap();
            let parsed_static = ParsedPath::parse_static(raw_path).unwrap();
            assert_eq!(
                parsed_owned.0,
                vec![offset(Access::Key(expected_key.into()), 1)],
                "raw_path = {raw_path:?}"
            );
            assert_eq!(parsed_static, parsed_owned);
            assert_eq!(
                parsed_owned,
                ParsedPath::parse(&parsed_owned.to_string()).unwrap()
            );
        }
    }

    #[test]
    fn parse_edge_case_idents_and_indices() {
        // Empty path
        assert_eq!(ParsedPath::parse("").unwrap().0, vec![]);
        assert_eq!(ParsedPath::parse_static("").unwrap().0, vec![]);

        // Leading bare idents, `+` prefix, digit-prefixed field names, post-bracket bare idents.
        assert_eq!(
            ParsedPath::parse("0.1").unwrap().0,
            vec![
                offset(Access::TupleIndex(0), 1),
                offset(Access::TupleIndex(1), 2),
            ]
        );
        assert_eq!(
            ParsedPath::parse("+5.x").unwrap().0,
            vec![
                offset(Access::TupleIndex(5), 2),
                offset(Access::Field("x".into()), 3),
            ]
        );
        assert_eq!(
            ParsedPath::parse(".+5.+foo.0foo.-1").unwrap().0,
            vec![
                offset(Access::TupleIndex(5), 1),
                offset(Access::Field("+foo".into()), 4),
                offset(Access::Field("0foo".into()), 9),
                offset(Access::Field("-1".into()), 14),
            ]
        );
        assert_eq!(
            ParsedPath::parse("0foo.+bar").unwrap().0,
            vec![
                offset(Access::Field("0foo".into()), 4),
                offset(Access::Field("+bar".into()), 5),
            ]
        );
        assert_eq!(
            ParsedPath::parse("[+5]foo").unwrap().0,
            vec![
                offset(Access::ListIndex(5), 1),
                offset(Access::Field("foo".into()), 7),
            ]
        );
        assert_eq!(
            ParsedPath::parse(r#"["a"]foo"#).unwrap().0,
            vec![
                offset(Access::Key("a".into()), 1),
                offset(Access::Field("foo".into()), 8),
            ]
        );
        assert_eq!(
            ParsedPath::parse("#+7").unwrap().0,
            vec![offset(Access::FieldIndex(7), 1)]
        );
        assert_eq!(
            ParsedPath::parse(r#"x."foo""#).unwrap().0,
            vec![
                offset(Access::Field("x".into()), 1),
                offset(Access::Field("\"foo\"".into()), 2),
            ]
        );

        // `usize::MAX`, leading zeros beyond `MAX_SAFE_DIGITS`, and tuple index overflow fallback.
        let max_str = usize::MAX.to_string();
        assert_eq!(
            ParsedPath::parse(&format!("[{max_str}]")).unwrap().0,
            vec![offset(Access::ListIndex(usize::MAX), 1)]
        );
        assert_eq!(
            ParsedPath::parse(&format!("#{max_str}")).unwrap().0,
            vec![offset(Access::FieldIndex(usize::MAX), 1)]
        );
        assert_eq!(
            ParsedPath::parse(&format!(".{max_str}")).unwrap().0,
            vec![offset(Access::TupleIndex(usize::MAX), 1)]
        );
        let overflow_str = format!("{max_str}0");
        assert_eq!(
            ParsedPath::parse(&format!(".{overflow_str}")).unwrap().0,
            vec![offset(Access::Field(overflow_str.into()), 1)]
        );
        assert_eq!(
            ParsedPath::parse("#000000000000000000005").unwrap().0,
            vec![offset(Access::FieldIndex(5), 1)]
        );
        assert_eq!(
            ParsedPath::parse("[000000000000000000005]").unwrap().0,
            vec![offset(Access::ListIndex(5), 1)]
        );
        assert_eq!(
            ParsedPath::parse(".000000000000000000005").unwrap().0,
            vec![offset(Access::TupleIndex(5), 1)]
        );

        // Long mixed path combining all 5 access kinds.
        let mut long_path = String::new();
        let mut expected = Vec::new();
        for i in 0..20 {
            let field = format!("field_name_example_{i:02}_UPPER");
            let off = long_path.len() + 1;
            long_path.push('.');
            long_path.push_str(&field);
            expected.push(offset(Access::Field(field.into()), off));

            let key = format!("map_key_{i:02}.with[symbols]");
            let off = long_path.len() + 1;
            long_path.push_str("[\"");
            long_path.push_str(&key);
            long_path.push_str("\"]");
            expected.push(offset(Access::Key(key.into()), off));

            let off = long_path.len() + 1;
            let _ = write!(long_path, "[{i}]");
            expected.push(offset(Access::ListIndex(i), off));

            let off = long_path.len() + 1;
            let _ = write!(long_path, "#{i}");
            expected.push(offset(Access::FieldIndex(i), off));

            let off = long_path.len() + 1;
            let _ = write!(long_path, ".{i}");
            expected.push(offset(Access::TupleIndex(i), off));
        }
        assert!(long_path.len() > 256);
        assert_eq!(ParsedPath::parse(&long_path).unwrap().0, expected);
    }
}
