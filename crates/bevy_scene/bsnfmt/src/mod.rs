#![allow(
    unused,
    reason = "Importing modules from bevy_scene_macros, but only using a few types and trait implementations"
)]
//! BSN Formatter

#[path = "../../macros/src/bsn/codegen.rs"]
mod bsn_codegen;
#[path = "../../macros/src/bsn/parse.rs"]
mod bsn_parse;
#[path = "../../macros/src/bsn/types.rs"]
mod bsn_types;

/// BSN internals
mod _bsn {
    #![allow(unused, reason = "Internal modules")]
    pub mod codegen {
        pub use crate::bsn_codegen::*;
    }
    pub mod parse {
        pub use crate::bsn_parse::*;
    }
    pub mod types {
        pub use crate::bsn_types::*;
    }
}

mod behavior;
mod traits;
pub mod types;
pub mod utils;

use crate::traits::BsnFmt;
use proc_macro2::TokenStream;
use std::{fmt::Display, str::FromStr};
use syn::parse::Parse;

/// Errors that can occur when formatting BSN
#[derive(Debug)]
pub enum FormatterError {
    /// Lexing error
    Lexing(proc_macro2::LexError),
    /// Parsing error
    Parsing(String, syn::Error),
}

impl Display for FormatterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FormatterError::Lexing(e) => {
                write!(f, "Failed to lex input string into TokenStream: {}", e)
            }
            FormatterError::Parsing(r#type, e) => {
                write!(f, "Failed to parse input into {}: {}", r#type, e)
            }
        }
    }
}

/// TODO
pub fn format_tokens<P: BsnFmt + Parse>(
    input: TokenStream,
    base_indent: usize,
    level: usize,
) -> Result<String, FormatterError> {
    syn::parse2::<P>(input)
        .map_err(|e| FormatterError::Parsing(std::any::type_name::<P>().to_owned(), e))
        .map(|ast| ast.fmt(base_indent, level))
}

/// TODO
pub fn format_str<P: BsnFmt + Parse>(
    input: &str,
    base_indent: usize,
    level: usize,
) -> Result<String, FormatterError> {
    let tokens = TokenStream::from_str(input).map_err(FormatterError::Lexing)?;
    format_tokens::<P>(tokens, base_indent, level)
}

#[cfg(test)]
mod tests {
    use super::format_str;
    use crate::{_bsn::types::BsnRoot, traits::BsnFmt};
    use pretty_assertions::assert_eq;
    use syn::parse::Parse;

    macro_rules! test_fmt_files {
        ($test_name:ident, $parser:ident) => {
            #[test]
            fn $test_name() {
                let input =
                    include_str!(concat!("../tests/", stringify!($test_name), "/input.bsn"));
                let expected = include_str!(concat!(
                    "../tests/",
                    stringify!($test_name),
                    "/expected.bsn"
                ));
                assert_format::<$parser>(input, expected);
            }
        };
    }

    fn assert_format<P: BsnFmt + Parse>(input: &str, expected: &str) {
        let res = format_str::<P>(input, 0, 0).expect("input should format");
        assert!(
            expected.lines().eq(res.lines()),
            "\n\n BSN fmt result does not match expected. \n\ngot:\n[{}]\n\nexpected:\n[{}]\n",
            res,
            expected,
        );
    }

    #[test]
    fn basic_entity() {
        let input = "# MyEntity ComponentA ComponentB (10)";
        let expected = "
#MyEntity
ComponentA
ComponentB(10)
    "
        .trim();
        assert_format::<BsnRoot>(input, expected);
    }

    #[test]
    fn nested_children() {
        let input = "# Parent Children [ #ChildA -- #ChildB Children [ #GrandChildA Children [] -- #GrandChildB ] ]";
        let expected = "
#Parent
Children [
    #ChildA
    --
    #ChildB
    Children [
        #GrandChildA
        Children []
        --
        #GrandChildB
    ]
]"
        .trim();
        assert_format::<BsnRoot>(input, expected);
    }

    #[test]
    fn turbofish() {
        let input = "MeshMaterial3d< StandardMaterial    >( asset_value( Color::WHITE ), )";
        let expected = "MeshMaterial3d<StandardMaterial>(asset_value(Color::WHITE))";
        assert_format::<BsnRoot>(input, expected);
    }

    #[test]
    fn method_chain() {
        let input = "MyComponent::default().methodA().methodB(1.0).methodC(true)";
        let expected = "
MyComponent::default()
    .methodA()
    .methodB(1.0)
    .methodC(true)
"
        .trim();
        assert_format::<BsnRoot>(input, expected);
    }

    test_fmt_files!(component_fields, BsnRoot);

    test_fmt_files!(ui_node, BsnRoot);

    test_fmt_files!(complex_template, BsnRoot);

    test_fmt_files!(patching_and_inheritance, BsnRoot);
}
