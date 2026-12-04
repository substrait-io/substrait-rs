// SPDX-License-Identifier: Apache-2.0

//! Scalar function definitions parsed from extension YAML.

use std::collections::HashMap;

use crate::text::simple_extensions::{
    ArgumentsItem as RawArgumentsItem, NullabilityHandling as RawNullabilityHandling,
    Options as RawOptions, ScalarFunction as RawScalarFunction, ScalarFunctionImplsItem as RawImpl,
    Type as RawType, VariadicBehavior as RawVariadicBehavior, VariadicBehaviorParameterConsistency,
};

use super::argument::{ArgumentsItem, ArgumentsItemError};
use super::extensions::TypeContext;
use super::return_type::ReturnType;
use super::type_parser::TypeParseError;
use super::types::ExtensionTypeError;
use crate::parse::Parse;
use thiserror::Error;

/// Errors that can occur when parsing scalar functions
#[derive(Debug, Error)]
pub enum ScalarFunctionError {
    /// Scalar function has no implementations
    #[error("Scalar function '{name}' must have at least one implementation")]
    NoImplementations {
        /// The function name
        name: String,
    },
    /// An argument's outer type kind is unresolved and has no signature short name.
    #[error(
        "Cannot construct signature for function '{function_name}': argument at index {argument_index} has no type short name"
    )]
    MissingArgumentShortName {
        /// The function name.
        function_name: String,
        /// The zero-based index of the argument.
        argument_index: usize,
    },
    /// Invalid variadic behavior
    #[error("Variadic behavior {field} must be a non-negative integer, got {value}")]
    InvalidVariadicBehavior {
        /// The field that was invalid (min or max)
        field: String,
        /// The invalid value
        value: f64,
    },
    /// Variadic min is greater than max
    #[error("Variadic min ({min}) must be less than or equal to max ({max})")]
    VariadicMinGreaterThanMax {
        /// The minimum value
        min: u32,
        /// The maximum value
        max: u32,
    },
    /// Error parsing function argument
    #[error("Argument error: {0}")]
    ArgumentError(#[from] ArgumentsItemError),
    /// Error parsing type in function signature
    #[error("Type error: {0}")]
    TypeError(#[from] ExtensionTypeError),
    /// Error parsing type expression
    #[error("Type parse error: {0}")]
    TypeParseError(#[from] TypeParseError),
    /// Feature not yet implemented
    #[error("Not yet implemented: {0}")]
    NotYetImplemented(String),
}

/// A scalar function implementation (overload), identified by its [signature](Self::signature).
#[derive(Clone, Debug, PartialEq)]
pub struct ScalarFunctionVariant {
    /// Function name
    pub name: String,
    /// Human-readable description of the function
    pub description: Option<String>,
    /// Function arguments with types and optional names/descriptions
    pub args: Vec<ArgumentsItem>,
    /// Configurable function options (e.g., overflow behavior, rounding modes)
    pub options: Options,
    /// Variadic argument behavior.
    ///
    /// `None` indicates the function is not variadic.
    pub variadic: Option<VariadicBehavior>,
    /// Whether the function output depends on session state (e.g., timezone, locale).
    ///
    /// Defaults to `false` per the Substrait spec.
    pub session_dependent: bool,
    /// Whether the function is deterministic (same inputs always produce same output).
    ///
    /// Defaults to `true` per the Substrait spec.
    pub deterministic: bool,
    /// How the function handles null inputs and produces nullable outputs.
    ///
    /// Defaults to [`NullabilityHandling::Mirror`] per the Substrait spec.
    pub nullability: NullabilityHandling,
    /// The return declaration, including any ordered numeric assignments.
    ///
    /// Variables are not bound and derivations are not evaluated during parsing.
    pub return_type: ReturnType,
    /// Language-specific implementation code (e.g., SQL, C++, Python)
    ///
    /// Maps language identifiers to implementation source code snippets.
    pub implementation: HashMap<String, String>,
}

impl ScalarFunctionVariant {
    /// Parse each implementation of a raw scalar function with the provided type context.
    pub(super) fn from_raw(
        raw: RawScalarFunction,
        ctx: &mut TypeContext,
    ) -> Result<Vec<Self>, ScalarFunctionError> {
        if raw.impls.is_empty() {
            return Err(ScalarFunctionError::NoImplementations { name: raw.name });
        }

        raw.impls
            .into_iter()
            .map(|impl_| Self::from_raw_impl(&raw.name, raw.description.as_deref(), impl_, ctx))
            .collect()
    }

    /// This implementation's function signature, such as `add:i32_i32`.
    ///
    /// Returns an error if an argument has no signature short name.
    ///
    /// See <https://substrait.io/extensions/#function-signature>.
    pub fn signature(&self) -> Result<String, ScalarFunctionError> {
        let argument_signature = self
            .args
            .iter()
            .enumerate()
            .map(|(argument_index, argument)| {
                argument
                    .short_name()
                    .ok_or_else(|| ScalarFunctionError::MissingArgumentShortName {
                        function_name: self.name.clone(),
                        argument_index,
                    })
            })
            .collect::<Result<Vec<_>, _>>()?
            .join("_");
        Ok(format!("{}:{argument_signature}", self.name))
    }

    /// Parse one implementation from raw YAML with the provided type context.
    fn from_raw_impl(
        name: &str,
        description: Option<&str>,
        raw: RawImpl,
        ctx: &mut TypeContext,
    ) -> Result<Self, ScalarFunctionError> {
        // Parse and validate the return type
        let return_type = match raw.return_.0 {
            RawType::String(s) => {
                let return_type = match ReturnType::parse(&s) {
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::UnsupportedNumericExpression(_),
                    )) => {
                        return Err(ScalarFunctionError::NotYetImplemented(
                            "Numeric expressions in type parameters - issue #449".to_string(),
                        ));
                    }
                    Err(ExtensionTypeError::ParseType(error)) => return Err(error.into()),
                    Err(ExtensionTypeError::InvalidAnyTypeVariable { .. })
                    | Err(ExtensionTypeError::ExpectedConcreteType { .. })
                    | Err(ExtensionTypeError::InvalidParameter(_)) => {
                        // Other numeric derivations are not yet supported.
                        // See: https://github.com/substrait-io/substrait-rs/issues/452
                        return Err(ScalarFunctionError::NotYetImplemented(
                            "Type variables in function signatures - issue #452".to_string(),
                        ));
                    }
                    Err(ExtensionTypeError::UnknownTypeName { name }) => {
                        return Err(ScalarFunctionError::TypeError(
                            ExtensionTypeError::UnknownTypeName { name },
                        ));
                    }
                    Err(e) => return Err(ScalarFunctionError::TypeError(e)),
                    Ok(expression) => expression,
                };
                return_type
                    .return_type
                    .visit_references(&mut |name| ctx.linked(name));
                return_type
            }
            RawType::Object(_) => {
                // Struct return types (YAML syntactic sugar) are not yet supported
                // See: https://github.com/substrait-io/substrait-rs/issues/450
                return Err(ScalarFunctionError::NotYetImplemented(
                    "Struct return types - issue #450".to_string(),
                ));
            }
        };

        let variadic = raw.variadic.map(|v| v.try_into()).transpose()?;

        let args = match raw.args {
            Some(a) => {
                a.0.into_iter()
                    .map(|raw_arg| parse_argument(raw_arg, ctx))
                    .collect::<Result<Vec<_>, _>>()?
            }
            None => Vec::new(),
        };

        Ok(ScalarFunctionVariant {
            name: name.to_string(),
            description: description.map(str::to_string),
            args,
            options: raw.options.as_ref().map(Options::from).unwrap_or_default(),
            variadic,
            session_dependent: raw.session_dependent.map(|b| b.0).unwrap_or(false),
            deterministic: raw.deterministic.map(|b| b.0).unwrap_or(true),
            nullability: raw
                .nullability
                .map(Into::into)
                .unwrap_or(NullabilityHandling::Mirror),
            return_type,
            implementation: raw
                .implementation
                .map(|i| i.0.into_iter().collect())
                .unwrap_or_default(),
        })
    }
}

/// Parse a function argument and record the extension types its type references.
fn parse_argument(
    raw: RawArgumentsItem,
    ctx: &mut TypeContext,
) -> Result<ArgumentsItem, ScalarFunctionError> {
    let argument = raw.parse(ctx)?;
    let argument_type = match &argument {
        ArgumentsItem::ValueArgument(value) => value.value(),
        ArgumentsItem::TypeArgument(type_argument) => type_argument.type_(),
        ArgumentsItem::EnumArgument(_) => return Ok(argument),
    };
    argument_type.visit_references(&mut |name| ctx.linked(name));
    Ok(argument)
}

/// Validated variadic behavior with min/max constraints
#[derive(Clone, Debug, PartialEq)]
pub struct VariadicBehavior {
    /// Minimum number of arguments
    pub min: u32,
    /// Maximum number of arguments (unlimited when None)
    pub max: Option<u32>,
    /// Whether all variadic parameters must have the same type.
    ///
    /// `None` when the parameter is not specified in the YAML. We cannot assume a default
    /// because the Substrait spec does not define default behavior for missing values
    /// (see <https://github.com/substrait-io/substrait/issues/928>).
    ///
    /// TODO: Once the spec defines default behavior, apply it and change this to a non-Option
    /// type (see issue #454).
    pub parameter_consistency: Option<ParameterConsistency>,
}

/// Specifies whether variadic parameters must have consistent types.
///
/// When a function's last argument is variadic with a type parameter (e.g., `fn(A, B, C...)`),
/// this controls type binding for the variadic arguments.
///
/// See: <https://github.com/substrait-io/substrait/issues/928>
#[derive(Clone, Debug, PartialEq)]
pub enum ParameterConsistency {
    /// All variadic arguments must have the same concrete type.
    ///
    /// For example, if `C` binds to `i32`, all variadic arguments must be `i32`.
    Consistent,
    /// Each variadic argument can have a different type.
    ///
    /// Each instance of the variadic parameter can bind to different types
    /// within the constraints of the type parameter.
    Inconsistent,
}

impl From<VariadicBehaviorParameterConsistency> for ParameterConsistency {
    fn from(raw: VariadicBehaviorParameterConsistency) -> Self {
        match raw {
            VariadicBehaviorParameterConsistency::Consistent => ParameterConsistency::Consistent,
            VariadicBehaviorParameterConsistency::Inconsistent => {
                ParameterConsistency::Inconsistent
            }
        }
    }
}

impl TryFrom<RawVariadicBehavior> for VariadicBehavior {
    type Error = ScalarFunctionError;

    fn try_from(raw: RawVariadicBehavior) -> Result<Self, Self::Error> {
        fn parse_bound(value: f64, field: &str) -> Result<u32, ScalarFunctionError> {
            if value < 0.0 || value.fract() != 0.0 {
                return Err(ScalarFunctionError::InvalidVariadicBehavior {
                    field: field.to_string(),
                    value,
                });
            }
            Ok(value as u32)
        }

        let min = raw
            .min
            .map(|v| parse_bound(v, "min"))
            .transpose()?
            .unwrap_or(0);
        let max = raw.max.map(|v| parse_bound(v, "max")).transpose()?;

        if let Some(max_val) = max
            && min > max_val
        {
            return Err(ScalarFunctionError::VariadicMinGreaterThanMax { min, max: max_val });
        }

        Ok(VariadicBehavior {
            min,
            max,
            parameter_consistency: raw.parameter_consistency.map(Into::into),
        })
    }
}

/// How a function handles null inputs and produces nullable outputs
#[derive(Clone, Debug, PartialEq)]
pub enum NullabilityHandling {
    /// Nullability of output mirrors the nullability of input(s)
    Mirror,
    /// Function explicitly declares the nullability of its output
    DeclaredOutput,
    /// Function handles nulls in a custom way per implementation
    Discrete,
}

impl From<RawNullabilityHandling> for NullabilityHandling {
    fn from(raw: RawNullabilityHandling) -> Self {
        match raw {
            RawNullabilityHandling::Mirror => NullabilityHandling::Mirror,
            RawNullabilityHandling::DeclaredOutput => NullabilityHandling::DeclaredOutput,
            RawNullabilityHandling::Discrete => NullabilityHandling::Discrete,
        }
    }
}

/// Validated function options
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options(pub HashMap<String, Vec<String>>);

impl From<&RawOptions> for Options {
    fn from(raw: &RawOptions) -> Self {
        Options(
            raw.0
                .iter()
                .map(|(k, v)| (k.clone(), v.values.clone()))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_variadic_invalid_values() {
        let invalid_cases = vec![
            (Some(-1.0), None, "negative min"),
            (None, Some(-2.5), "negative max"),
            (Some(7.2), None, "non-integer min"),
            (None, Some(3.5), "non-integer max"),
            (Some(5.0), Some(3.0), "min greater than max"),
        ];

        for (min, max, description) in invalid_cases {
            let raw = RawVariadicBehavior {
                min,
                max,
                parameter_consistency: None,
            };
            assert!(
                VariadicBehavior::try_from(raw).is_err(),
                "expected error for {}",
                description
            );
        }
    }

    #[test]
    fn test_variadic_valid() {
        let raw = RawVariadicBehavior {
            min: Some(1.0),
            max: Some(5.0),
            parameter_consistency: None,
        };
        let result = VariadicBehavior::try_from(raw).unwrap();
        assert_eq!(result.min, 1);
        assert_eq!(result.max, Some(5));
    }

    #[test]
    fn test_variadic_none_values() {
        let raw = RawVariadicBehavior {
            min: None,
            max: None,
            parameter_consistency: None,
        };
        let result = VariadicBehavior::try_from(raw).unwrap();
        assert_eq!(result.min, 0);
        assert_eq!(result.max, None);
    }

    #[test]
    fn test_no_implementations_error() {
        use crate::text::simple_extensions::ScalarFunction as RawScalarFunction;

        let raw = RawScalarFunction {
            deprecated: None,
            name: "empty_function".to_string(),
            description: None,
            metadata: Default::default(),
            impls: vec![],
        };

        let mut ctx = super::super::extensions::TypeContext::default();
        let result = ScalarFunctionVariant::from_raw(raw, &mut ctx);

        assert!(matches!(
            result,
            Err(ScalarFunctionError::NoImplementations { name })
            if name == "empty_function"
        ));
    }

    #[test]
    fn test_scalar_function_with_single_impl() {
        use crate::text::simple_extensions::{
            ReturnValue, ScalarFunction as RawScalarFunction, ScalarFunctionImplsItem,
            Type as RawType,
        };

        let raw = RawScalarFunction {
            deprecated: None,
            name: "add".to_string(),
            description: Some("Addition function".to_string()),
            metadata: Default::default(),
            impls: vec![ScalarFunctionImplsItem {
                args: None,
                deprecated: None,
                description: None,
                options: None,
                variadic: None,
                session_dependent: None,
                deterministic: None,
                nullability: None,
                return_: ReturnValue(RawType::String("i32".to_string())),
                implementation: None,
            }],
        };

        let mut ctx = super::super::extensions::TypeContext::default();
        let result = ScalarFunctionVariant::from_raw(raw, &mut ctx).unwrap();
        let [result] = result.as_slice() else {
            panic!("expected one implementation, got {result:?}");
        };

        assert_eq!(result.name, "add");
        assert_eq!(result.description, Some("Addition function".to_string()));
        assert_eq!(result.signature().unwrap(), "add:");

        use super::super::types::{Type, TypeKind};
        assert_eq!(result.return_type, Type::new(TypeKind::I32, false).into());
    }

    #[test]
    fn test_options_conversion() {
        use crate::text::simple_extensions::{Options as RawOptions, OptionsValue};
        use indexmap::IndexMap;

        let mut raw_map = IndexMap::new();
        raw_map.insert(
            "overflow".to_string(),
            OptionsValue {
                values: vec!["SILENT".to_string(), "ERROR".to_string()],
                description: None,
            },
        );

        let raw = RawOptions(raw_map);
        let options = Options::from(&raw);

        assert_eq!(options.0.len(), 1);
        assert_eq!(
            options.0.get("overflow").unwrap(),
            &vec!["SILENT".to_string(), "ERROR".to_string()]
        );
    }
}
