// SPDX-License-Identifier: Apache-2.0

//! Aggregate function definitions parsed from extension YAML.

use std::collections::HashMap;

use crate::text::simple_extensions::{
    AggregateFunction as RawAggregateFunction, AggregateFunctionImplsItem as RawImpl,
    ScalarFunctionImplsItem as RawScalarImpl,
};

use super::argument::ArgumentsItem;
use super::extensions::TypeContext;
use super::function_signature;
use super::return_type::ReturnType;
use super::scalar_functions::{
    NullabilityHandling, Options, ScalarFunctionError, ScalarFunctionVariant, VariadicBehavior,
};
use thiserror::Error;

/// Errors that can occur when parsing aggregate functions
#[derive(Debug, Error)]
pub enum AggregateFunctionError {
    /// Aggregate function has no implementations
    #[error("Aggregate function '{name}' must have at least one implementation")]
    NoImplementations {
        /// The function name
        name: String,
    },
    /// Invalid maximum set size
    #[error("maxset must be an integer between 0 and 9007199254740991, got {value}")]
    InvalidMaxSet {
        /// The invalid value
        value: f64,
    },
    /// Error parsing the fields shared with scalar function implementations
    #[error(transparent)]
    FunctionError(#[from] ScalarFunctionError),
}

/// An aggregate function implementation (overload), identified by its [signature](Self::signature).
#[derive(Clone, Debug, PartialEq)]
pub struct AggregateFunctionVariant {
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
    /// Whether the result is sensitive to the order of its input.
    ///
    /// Defaults to `false` per the Substrait spec.
    pub ordered: bool,
    /// Maximum number of input values.
    ///
    /// `None` means unlimited, the Substrait default.
    /// Explicit values are currently limited to 2^53 - 1 by the raw floating-point type.
    pub max_set: Option<u64>,
}

impl AggregateFunctionVariant {
    /// Parse each implementation of a raw aggregate function with the provided type context.
    pub(super) fn from_raw(
        raw: RawAggregateFunction,
        ctx: &mut TypeContext,
    ) -> Result<Vec<Self>, AggregateFunctionError> {
        if raw.impls.is_empty() {
            return Err(AggregateFunctionError::NoImplementations { name: raw.name });
        }

        // Validate every maxset before an unsupported return type can skip the function.
        for impl_ in &raw.impls {
            if let Some(maxset) = &impl_.maxset {
                parse_max_set(maxset.0)?;
            }
        }

        raw.impls
            .into_iter()
            .map(|impl_| Self::from_raw_impl(&raw.name, raw.description.as_deref(), impl_, ctx))
            .collect()
    }

    /// This implementation's function signature, such as `avg:fp64`.
    ///
    /// See <https://substrait.io/extensions/#function-signature>.
    pub fn signature(&self) -> String {
        function_signature(&self.name, &self.args)
    }

    /// Parse one implementation from raw YAML with the provided type context.
    fn from_raw_impl(
        name: &str,
        description: Option<&str>,
        raw: RawImpl,
        ctx: &mut TypeContext,
    ) -> Result<Self, AggregateFunctionError> {
        let RawImpl {
            args,
            decomposable: _,
            deprecated,
            description: impl_description,
            deterministic,
            implementation,
            intermediate: _,
            maxset,
            nullability,
            options,
            ordered,
            return_,
            session_dependent,
            variadic,
        } = raw;

        // An aggregate implementation shares every field of a scalar one, so
        // parse those the same way.
        let ScalarFunctionVariant {
            name,
            description,
            args,
            options,
            variadic,
            session_dependent,
            deterministic,
            nullability,
            return_type,
            implementation,
        } = ScalarFunctionVariant::from_raw_impl(
            name,
            description,
            RawScalarImpl {
                args,
                deprecated,
                description: impl_description,
                deterministic,
                implementation,
                nullability,
                options,
                return_,
                session_dependent,
                variadic,
            },
            ctx,
        )?;

        let max_set = maxset.map(|maxset| parse_max_set(maxset.0)).transpose()?;

        Ok(AggregateFunctionVariant {
            name,
            description,
            args,
            options,
            variadic,
            session_dependent,
            deterministic,
            nullability,
            return_type,
            implementation,
            ordered: ordered.map(|o| o.0).unwrap_or(false),
            max_set,
        })
    }
}

fn parse_max_set(value: f64) -> Result<u64, AggregateFunctionError> {
    // TODO: Remove the safe-integer limit when adopting the integer-preserving raw type:
    // https://github.com/substrait-io/substrait/pull/1393
    // Reject 2^53 too: a larger YAML integer can already have rounded to that boundary.
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    if !(0.0..=MAX_SAFE_INTEGER).contains(&value) || value.fract() != 0.0 {
        return Err(AggregateFunctionError::InvalidMaxSet { value });
    }
    Ok(value as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::text::simple_extensions::{ExtensionFile, SimpleExtensionsError};
    use crate::text::simple_extensions::{Maxset, Ordered, ReturnValue, Type as RawType};

    fn raw_impl() -> RawImpl {
        RawImpl {
            args: None,
            decomposable: None,
            deprecated: None,
            description: None,
            deterministic: None,
            implementation: None,
            intermediate: None,
            maxset: None,
            nullability: None,
            options: None,
            ordered: None,
            return_: ReturnValue(RawType::String("i64".to_string())),
            session_dependent: None,
            variadic: None,
        }
    }

    fn parse(raw: RawImpl) -> Result<AggregateFunctionVariant, AggregateFunctionError> {
        let raw = RawAggregateFunction {
            deprecated: None,
            name: "count".to_string(),
            description: Some("Count values.".to_string()),
            metadata: Default::default(),
            impls: vec![raw],
        };
        let mut ctx = TypeContext::default();
        let mut variants = AggregateFunctionVariant::from_raw(raw, &mut ctx)?;
        assert_eq!(variants.len(), 1);
        Ok(variants.remove(0))
    }

    #[test]
    fn test_no_implementations_error() {
        let raw = RawAggregateFunction {
            deprecated: None,
            name: "empty_function".to_string(),
            description: None,
            metadata: Default::default(),
            impls: vec![],
        };

        let mut ctx = TypeContext::default();
        let result = AggregateFunctionVariant::from_raw(raw, &mut ctx);

        assert!(matches!(
            result,
            Err(AggregateFunctionError::NoImplementations { name })
            if name == "empty_function"
        ));
    }

    #[test]
    fn test_defaults() {
        let function = parse(raw_impl()).unwrap();

        assert_eq!(function.name, "count");
        assert_eq!(function.description, Some("Count values.".to_string()));
        assert_eq!(function.signature(), "count:");
        assert!(!function.ordered);
        assert_eq!(function.max_set, None);
    }

    #[test]
    fn test_ordered_and_max_set() {
        let function = parse(RawImpl {
            ordered: Some(Ordered(true)),
            maxset: Some(Maxset(3.0)),
            ..raw_impl()
        })
        .unwrap();

        assert!(function.ordered);
        assert_eq!(function.max_set, Some(3));
    }

    #[test]
    fn test_invalid_max_set() {
        for value in [-1.0, 2.5, 2f64.powi(64)] {
            assert!(
                matches!(
                    parse(RawImpl {
                        maxset: Some(Maxset(value)),
                        ..raw_impl()
                    }),
                    Err(AggregateFunctionError::InvalidMaxSet { value: got }) if got == value
                ),
                "{value}"
            );
        }
    }

    #[test]
    fn test_max_set_safe_integer_boundaries_parse_from_yaml() {
        for value in [0_u64, 9_007_199_254_740_991] {
            let yaml = format!(
                "urn: extension:example.com:aggregates
aggregate_functions:
  - name: example
    impls:
      - return: i64
        maxset: {value}
"
            );
            let file = ExtensionFile::read_from_str(&yaml).unwrap();
            let function = file.extension().get_aggregate_function("example:").unwrap();
            assert_eq!(function.max_set, Some(value));
        }
    }

    #[test]
    fn test_max_set_outside_safe_integer_range_is_rejected_from_yaml() {
        for value in ["9007199254740992", "9007199254740993"] {
            let yaml = format!(
                "urn: extension:example.com:aggregates
aggregate_functions:
  - name: example
    impls:
      - return: i64
        maxset: {value}
"
            );
            assert!(
                matches!(
                    ExtensionFile::read_from_str(&yaml),
                    Err(SimpleExtensionsError::AggregateFunctionError(
                        AggregateFunctionError::InvalidMaxSet { .. }
                    ))
                ),
                "maxset: {value}"
            );
        }
    }

    #[test]
    fn test_invalid_max_set_is_rejected_in_both_overload_orders() {
        let unsupported = "      - return: {field: i64}\n";
        let invalid = "      - return: i64\n        maxset: -1\n";
        for overloads in [
            format!("{unsupported}{invalid}"),
            format!("{invalid}{unsupported}"),
        ] {
            let yaml = format!(
                "urn: extension:example.com:aggregates
aggregate_functions:
  - name: example
    impls:
{overloads}"
            );
            assert!(matches!(
                ExtensionFile::read_from_str(&yaml),
                Err(SimpleExtensionsError::AggregateFunctionError(
                    AggregateFunctionError::InvalidMaxSet { value }
                )) if value == -1.0
            ));
        }
    }

    #[test]
    fn test_invalid_max_set_is_rejected_on_unsupported_overload() {
        let yaml = r#"urn: extension:example.com:aggregates
aggregate_functions:
  - name: example
    impls:
      - return: {field: i64}
        maxset: -1
"#;
        assert!(matches!(
            ExtensionFile::read_from_str(yaml),
            Err(SimpleExtensionsError::AggregateFunctionError(
                AggregateFunctionError::InvalidMaxSet { value }
            )) if value == -1.0
        ));
    }
}
