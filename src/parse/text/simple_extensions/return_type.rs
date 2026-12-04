// SPDX-License-Identifier: Apache-2.0

//! Return declarations retained without binding parameters or evaluating derivations.

use std::fmt;

use super::types::{ExtensionTypeError, IntegerParameter, Type};

/// A return declaration, with any ordered assignments and its final type.
#[derive(Clone, Debug, PartialEq)]
pub struct ReturnType {
    /// Assignments in source order, retained without evaluation.
    pub assignments: Vec<Assignment>,
    /// The final type, which may refer to assigned names.
    pub return_type: Type,
}

/// An assignment to a named parameter in a return derivation.
#[derive(Clone, Debug, PartialEq)]
pub struct Assignment {
    /// The parameter being assigned.
    pub name: String,
    /// The unevaluated expression assigned to the parameter.
    pub value: AssignmentValue,
}

/// A supported assignment expression, retained without evaluation.
///
/// Only integer-valued assignments are currently supported. The derivation
/// language also allows boolean and type values, which may be supported later.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum AssignmentValue {
    /// An integer literal, parameter, or expression.
    Integer(IntegerParameter),
}

impl fmt::Display for AssignmentValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer(value) => write!(f, "{value}"),
        }
    }
}

impl ReturnType {
    /// Parse a plain type or ordered integer assignments followed by a final type.
    ///
    /// Assignment names are retained without binding or evaluation.
    pub fn parse(source: &str) -> Result<Self, ExtensionTypeError> {
        super::type_parser::parse_return_type(source)
    }
}

impl From<Type> for ReturnType {
    fn from(return_type: Type) -> Self {
        Self {
            assignments: Vec::new(),
            return_type,
        }
    }
}

impl fmt::Display for ReturnType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for assignment in &self.assignments {
            writeln!(f, "{} = {}", assignment.name, assignment.value)?;
        }
        write!(f, "{}", self.return_type)
    }
}

#[cfg(test)]
mod tests {
    use super::super::types::TypeKind;
    use super::*;

    #[test]
    fn parse_plain_return_types() {
        assert_eq!(
            ReturnType::parse("i32\n").unwrap(),
            ReturnType {
                assignments: vec![],
                return_type: Type::new(TypeKind::I32, false),
            }
        );
    }

    #[test]
    fn plain_symbolic_types_have_no_assignments_but_remain_symbolic() {
        let return_type = ReturnType::parse("varchar<L>").unwrap();

        assert!(return_type.assignments.is_empty());
        assert_eq!(
            return_type.return_type,
            Type::new(
                TypeKind::VarChar {
                    length: IntegerParameter::Variable("L".into()),
                },
                false,
            ),
        );
        assert!(!return_type.return_type.is_concrete());
    }

    #[test]
    fn parse_derivations_validate_the_final_type() {
        assert!(matches!(
            ReturnType::parse("P = 1\ndecimal<39, 0>"),
            Err(ExtensionTypeError::InvalidParameterRange { .. })
        ));
    }

    #[test]
    fn integer_conditional_returns_roundtrip() {
        for source in [
            "varchar<(P >= 1 AND P <= 10) ? P : 10>",
            "varchar<(!(P = 1) OR P != 2) ? 1 : 2>",
            "varchar<IF P < 1 THEN 1 ELSE P>",
            "varchar<((P > 1) ? Q > 2 : Q < 3) ? 1 : 2>",
            "u!box<(P > 1) ? 2 : 3>",
        ] {
            let parsed =
                ReturnType::parse(source).unwrap_or_else(|error| panic!("{source}: {error}"));
            assert_eq!(
                ReturnType::parse(&parsed.to_string()).unwrap(),
                parsed,
                "{source}"
            );
        }
    }

    #[test]
    fn type_conditionals_preserve_both_branches_without_evaluation() {
        let parsed = ReturnType::parse("P > 10 ? i64 : i32").unwrap();
        let return_type = &parsed.return_type;
        let TypeKind::Conditional {
            condition,
            then_type,
            else_type,
        } = &return_type.kind
        else {
            panic!("expected a conditional type");
        };
        assert!(matches!(
            condition.as_ref(),
            super::super::BooleanExpr::Compare { .. }
        ));
        assert_eq!(then_type.kind, TypeKind::I64);
        assert_eq!(else_type.kind, TypeKind::I32);
        assert!(!return_type.is_concrete());
        assert_eq!(ReturnType::parse(&parsed.to_string()).unwrap(), parsed);
    }

    #[test]
    fn typed_conditional_returns_roundtrip() {
        for source in [
            "if P > 10 then decimal<10, 2> else decimal<P, 2>",
            "list<(P > 1) ? i32? : i64>",
            "map<string, (P > 1) ? list<i32> : list<i64>>",
            "func<i32 -> (P > 1) ? i32 : i64>",
            "P > 1 ? (Q > 2 ? i32 : i64) : fp64",
            "P = 10\nlist<(P > 1) ? i32 : i64>",
            "u!box<(P > 1) ? i32 : i64>",
        ] {
            let parsed =
                ReturnType::parse(source).unwrap_or_else(|error| panic!("{source}: {error}"));
            assert_eq!(
                ReturnType::parse(&parsed.to_string()).unwrap(),
                parsed,
                "{source}"
            );
        }
    }

    #[test]
    fn type_conditionals_validate_both_branches() {
        for source in [
            "P > 1 ? decimal<39, 0> : i32",
            "P > 1 ? i32 : decimal<39, 0>",
        ] {
            assert!(matches!(
                ReturnType::parse(source),
                Err(ExtensionTypeError::InvalidParameterRange { .. })
            ));
        }
    }

    #[test]
    fn return_type_display_roundtrips() {
        for source in ["i32", "P = 10\nS = 2\ndecimal<P, S>"] {
            assert_eq!(ReturnType::parse(source).unwrap().to_string(), source);
        }
    }
}
