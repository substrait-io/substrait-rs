// SPDX-License-Identifier: Apache-2.0

//! Parsed type AST used by the simple extensions type parser.
//!
//! This module provides syntactic parsing of Substrait type strings into an AST.
//! It does NOT validate that type names are valid builtins or that extension types exist -
//! semantic validation occurs later when converting to [`Type`](super::types::Type).
//!
//! Parsing uses the parser generated from the official Substrait type grammar,
//! published as the [`substrait_antlr`] crate.

use super::type_parser::TypeParseError;
use super::types::IntegerParameter;

/// A parsed type expression from a type string, with lifetime tied to the original string.
///
/// This represents the syntactic structure only - type names are not validated.
/// Convert to [`Type`](super::types::Type) for semantic validation.
#[derive(Clone, Debug, PartialEq)]
pub enum TypeExpr<'a> {
    /// A type without the `u!` prefix (expected to be a builtin like `i32`, `List`, etc.)
    ///
    /// Contains: (name, parameters, nullable)
    Simple(&'a str, Vec<TypeExprParam<'a>>, bool),
    /// A user-defined extension type with the `u!` prefix (e.g., `u!geometry`)
    ///
    /// Contains: (name without `u!` prefix, parameters, nullable)
    UserDefined(&'a str, Vec<TypeExprParam<'a>>, bool),
    /// Type variable (e.g., `any1`, `any2`)
    ///
    /// Contains: (variable id, nullable)
    TypeVariable(u32, bool),
    /// A function type (e.g., `func<i32 -> i64>`)
    ///
    /// Contains: (parameters, return type, nullable)
    Func(Vec<TypeExprParam<'a>>, Box<TypeExpr<'a>>, bool),
}

/// A parsed parameter to a parameterized type
#[derive(Clone, Debug, PartialEq)]
pub enum TypeExprParam<'a> {
    /// A nested type parameter
    Type(TypeExpr<'a>),
    /// An integer literal, named numeric parameter, or unevaluated expression.
    Integer(IntegerParameter),
}

impl<'a> TypeExpr<'a> {
    /// Parse a type string into a [`TypeExpr`].
    pub fn parse(type_str: &'a str) -> Result<Self, TypeParseError> {
        super::type_parser::parse(type_str)
    }
}

#[cfg(test)]
mod tests {
    use super::super::types::{ExtensionTypeError, Type, TypeKind};
    use super::*;

    fn parse(expr: &str) -> TypeExpr<'_> {
        TypeExpr::parse(expr).expect("parse succeeds")
    }

    fn parse_type(expr: &str) -> Type {
        Type::parse(expr).expect("parse succeeds")
    }

    #[test]
    fn test_simple_types() {
        let cases = vec![
            ("i32", Type::new(TypeKind::I32, false)),
            ("i32?", Type::new(TypeKind::I32, true)),
            ("date", Type::new(TypeKind::Date, false)),
            ("interval_year?", Type::new(TypeKind::IntervalYear, true)),
            ("uuid", Type::new(TypeKind::Uuid, false)),
            ("any", Type::new(TypeKind::Any, false)),
        ];

        for (expr, expected) in cases {
            assert_eq!(parse_type(expr), expected, "unexpected parse for {expr}");
        }
    }

    #[test]
    fn test_type_variables() {
        let cases = vec![
            ("any1", Type::new(TypeKind::Variable { id: 1 }, false)),
            ("any2?", Type::new(TypeKind::Variable { id: 2 }, true)),
        ];

        for (expr, expected) in cases {
            assert_eq!(
                parse_type(expr),
                expected,
                "unexpected variable parse for {expr}"
            );
        }
    }

    #[test]
    fn test_user_defined_and_parameters() {
        let cases = [
            (
                "u!geo?<i32?, u!point<i32, i32>>",
                TypeExpr::UserDefined(
                    "geo",
                    vec![
                        TypeExprParam::Type(TypeExpr::Simple("i32", vec![], true)),
                        TypeExprParam::Type(TypeExpr::UserDefined(
                            "point",
                            vec![
                                TypeExprParam::Type(TypeExpr::Simple("i32", vec![], false)),
                                TypeExprParam::Type(TypeExpr::Simple("i32", vec![], false)),
                            ],
                            false,
                        )),
                    ],
                    true,
                ),
            ),
            (
                "Map?<i32, string>",
                TypeExpr::Simple(
                    "Map",
                    vec![
                        TypeExprParam::Type(TypeExpr::Simple("i32", vec![], false)),
                        TypeExprParam::Type(TypeExpr::Simple("string", vec![], false)),
                    ],
                    true,
                ),
            ),
        ];
        for (expr, expected) in cases {
            assert_eq!(parse(expr), expected, "unexpected parse for {expr}");
        }
    }

    #[test]
    fn test_function_types() {
        let cases = vec![
            (
                "func<i32 -> i64>",
                TypeExpr::Func(
                    vec![TypeExprParam::Type(TypeExpr::Simple("i32", vec![], false))],
                    Box::new(TypeExpr::Simple("i64", vec![], false)),
                    false,
                ),
            ),
            (
                "FUNC?<any1 -> any2>",
                TypeExpr::Func(
                    vec![TypeExprParam::Type(TypeExpr::TypeVariable(1, false))],
                    Box::new(TypeExpr::TypeVariable(2, false)),
                    true,
                ),
            ),
            (
                "func<(i32, list<any1>) -> i64?>",
                TypeExpr::Func(
                    vec![
                        TypeExprParam::Type(TypeExpr::Simple("i32", vec![], false)),
                        TypeExprParam::Type(TypeExpr::Simple(
                            "list",
                            vec![TypeExprParam::Type(TypeExpr::TypeVariable(1, false))],
                            false,
                        )),
                    ],
                    Box::new(TypeExpr::Simple("i64", vec![], true)),
                    false,
                ),
            ),
            (
                "func<i32 -> func<i64 -> i64>>",
                TypeExpr::Func(
                    vec![TypeExprParam::Type(TypeExpr::Simple("i32", vec![], false))],
                    Box::new(TypeExpr::Func(
                        vec![TypeExprParam::Type(TypeExpr::Simple("i64", vec![], false))],
                        Box::new(TypeExpr::Simple("i64", vec![], false)),
                        false,
                    )),
                    false,
                ),
            ),
        ];

        for (expr, expected) in cases {
            assert_eq!(parse(expr), expected, "unexpected parse for {expr}");
        }
    }

    #[test]
    fn test_nested_function_parameters_and_containers() {
        let inner = parse("func<i32 -> i64>");
        assert_eq!(
            parse("func<func<i32 -> i64> -> boolean>"),
            TypeExpr::Func(
                vec![TypeExprParam::Type(inner.clone())],
                Box::new(parse("boolean")),
                false,
            )
        );
        assert_eq!(
            parse("list<func<i32 -> i64>>"),
            TypeExpr::Simple("list", vec![TypeExprParam::Type(inner)], false)
        );
    }

    #[test]
    fn test_multiple_function_parameters_require_parentheses() {
        for input in [
            "func<i32, i64 -> boolean>",
            "func<list<i32>, map<string, i64> -> boolean>",
            "func<func<i32 -> i64>, i32 -> boolean>",
            "list<func<i32, i64 -> boolean>>",
            "func<i32 -> func<i32, i64 -> boolean>>",
        ] {
            assert!(Type::parse(input).is_err(), "{input}");
        }
    }

    #[test]
    fn test_single_function_parameter_can_contain_commas() {
        assert_eq!(
            parse("func<map<string, i64> -> boolean>"),
            TypeExpr::Func(
                vec![TypeExprParam::Type(parse("map<string, i64>"))],
                Box::new(parse("boolean")),
                false,
            )
        );
    }

    #[test]
    fn test_function_parameters_cannot_be_empty() {
        for input in [
            "func<(i32,) -> i64>",
            "func<(i32, ) -> i64>",
            "func<(,i32) -> i64>",
            "func<(i32,,i64) -> boolean>",
            "func<(func<i32 -> i64>,) -> boolean>",
            "func<() -> i64>",
            "func<i32, i64>",
        ] {
            assert!(
                matches!(
                    Type::parse(input),
                    Err(ExtensionTypeError::ParseType(TypeParseError::Syntax { .. }))
                ),
                "{input}"
            );
        }
    }

    #[test]
    fn test_whitespace_between_tokens() {
        assert_eq!(
            parse(" Map ? < string , List < i32 > > "),
            TypeExpr::Simple(
                "Map",
                vec![
                    TypeExprParam::Type(parse("string")),
                    TypeExprParam::Type(parse("List<i32>"))
                ],
                true,
            )
        );
    }

    #[test]
    fn test_malformed_types_and_trailing_tokens() {
        for input in [
            "",
            "list<i32",
            "i32 i64",
            "list<i32>>",
            "func<i32 -> i64>garbage",
            "func<(i32 -> i64>",
        ] {
            assert!(Type::parse(input).is_err(), "{input}");
        }
    }

    #[test]
    fn test_variation_not_supported() {
        let cases = vec!["i32[1]", "Foo?[1]", "u!bar[2]"];

        for expr in cases {
            match Type::parse(expr) {
                Err(ExtensionTypeError::ParseType(TypeParseError::UnsupportedVariation(s))) => {
                    assert_eq!(s, expr)
                }
                other => panic!("expected UnsupportedVariation for {expr}, got {other:?}"),
            }
        }
    }
}
