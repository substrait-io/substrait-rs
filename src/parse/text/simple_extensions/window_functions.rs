// SPDX-License-Identifier: Apache-2.0

//! Window function definitions parsed from extension YAML.
//!
//! Decomposability and intermediate state declarations are not yet retained,
//! matching aggregate function parsing.

use std::collections::HashMap;

use thiserror::Error;

use crate::text::simple_extensions::{
    AggregateFunction as RawAggregateFunction, AggregateFunctionImplsItem as RawAggregateImpl,
    WindowFunction as RawWindowFunction, WindowFunctionImplsItem as RawImpl,
    WindowFunctionImplsItemWindowType as RawWindowType,
};

use super::aggregate_functions::{AggregateFunctionError, AggregateFunctionVariant};
use super::argument::ArgumentsItem;
use super::extensions::TypeContext;
use super::function_signature;
use super::return_type::ReturnType;
use super::scalar_functions::{NullabilityHandling, Options, VariadicBehavior};

/// Errors that can occur when parsing window functions.
#[derive(Debug, Error)]
pub enum WindowFunctionError {
    /// Window function has no implementations.
    #[error("Window function '{name}' must have at least one implementation")]
    NoImplementations {
        /// The function name.
        name: String,
    },
    /// Error parsing fields shared with aggregate function implementations.
    #[error(transparent)]
    FunctionError(#[from] AggregateFunctionError),
}

/// The data a window function needs before it can produce results.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WindowType {
    /// The function can produce results without seeing the entire partition.
    Streaming,
    /// The function needs the entire partition.
    #[default]
    Partition,
}

impl From<RawWindowType> for WindowType {
    fn from(raw: RawWindowType) -> Self {
        match raw {
            RawWindowType::Streaming => Self::Streaming,
            RawWindowType::Partition => Self::Partition,
        }
    }
}

/// A window function implementation (overload), identified by its [signature](Self::signature).
#[derive(Clone, Debug, PartialEq)]
pub struct WindowFunctionVariant {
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
    /// Whether the function needs the entire partition before producing results.
    ///
    /// Defaults to [`WindowType::Partition`] per the Substrait spec.
    pub window_type: WindowType,
}

impl WindowFunctionVariant {
    /// Parse each implementation with the provided type context.
    pub(super) fn from_raw(
        raw: RawWindowFunction,
        ctx: &mut TypeContext,
    ) -> Result<Vec<Self>, WindowFunctionError> {
        if raw.impls.is_empty() {
            return Err(WindowFunctionError::NoImplementations { name: raw.name });
        }

        // Window implementations inherit all aggregate fields. Keep their window types
        // in declaration order while the aggregate parser validates all implementations.
        let (impls, window_types): (Vec<_>, Vec<_>) = raw
            .impls
            .into_iter()
            .map(|raw| {
                let RawImpl {
                    args,
                    decomposable,
                    deprecated,
                    description,
                    deterministic,
                    implementation,
                    intermediate,
                    maxset,
                    nullability,
                    options,
                    ordered,
                    return_,
                    session_dependent,
                    variadic,
                    window_type,
                } = raw;
                (
                    RawAggregateImpl {
                        args,
                        decomposable,
                        deprecated,
                        description,
                        deterministic,
                        implementation,
                        intermediate,
                        maxset,
                        nullability,
                        options,
                        ordered,
                        return_,
                        session_dependent,
                        variadic,
                    },
                    window_type.map(WindowType::from).unwrap_or_default(),
                )
            })
            .unzip();

        let implementations = AggregateFunctionVariant::from_raw(
            RawAggregateFunction {
                name: raw.name,
                description: raw.description,
                deprecated: raw.deprecated,
                metadata: raw.metadata,
                impls,
            },
            ctx,
        )?;

        Ok(implementations
            .into_iter()
            .zip(window_types)
            .map(|(function, window_type)| {
                let AggregateFunctionVariant {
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
                    ordered,
                    max_set,
                } = function;
                Self {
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
                    ordered,
                    max_set,
                    window_type,
                }
            })
            .collect())
    }

    /// This implementation's function signature, such as `ntile:i64` or `rank:`.
    ///
    /// See <https://substrait.io/extensions/#function-signature>.
    pub fn signature(&self) -> String {
        function_signature(&self.name, &self.args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::text::simple_extensions::{ExtensionFile, SimpleExtensionsError};

    #[test]
    fn defaults_to_partition() {
        let file = ExtensionFile::read_from_str(
            "urn: extension:example.com:windows
window_functions:
  - name: rank
    description: Rank within a partition.
    impls:
      - return: i64
",
        )
        .unwrap();
        let function = file.extension().get_window_function("rank:").unwrap();
        assert_eq!(function.name, "rank");
        assert_eq!(
            function.description.as_deref(),
            Some("Rank within a partition.")
        );
        assert_eq!(function.window_type, WindowType::Partition);
        assert_eq!(function.return_type.to_string(), "i64");
        assert!(function.args.is_empty());
        assert!(function.options.0.is_empty());
        assert!(function.variadic.is_none());
        assert!(!function.session_dependent);
        assert!(function.deterministic);
        assert_eq!(function.nullability, NullabilityHandling::Mirror);
        assert!(function.implementation.is_empty());
        assert!(!function.ordered);
        assert_eq!(function.max_set, None);
    }

    #[test]
    fn preserves_inherited_fields_and_each_overloads_window_type() {
        let file = ExtensionFile::read_from_str(
            "urn: extension:example.com:windows
window_functions:
  - name: example
    impls:
      - args: [{value: i64}]
        options:
          overflow:
            values: [ERROR, SILENT]
        variadic: {min: 1, max: 3}
        sessionDependent: true
        deterministic: false
        nullability: DECLARED_OUTPUT
        implementation: {rust: example_impl}
        ordered: true
        maxset: 3
        return: i64?
        window_type: STREAMING
      - args: [{value: fp64}]
        return: fp64
        window_type: PARTITION
",
        )
        .unwrap();
        let streaming = file.extension().get_window_function("example:i64").unwrap();
        assert_eq!(streaming.window_type, WindowType::Streaming);
        assert_eq!(streaming.args.len(), 1);
        assert_eq!(streaming.options.0["overflow"], ["ERROR", "SILENT"]);
        let variadic = streaming.variadic.as_ref().unwrap();
        assert_eq!(variadic.min, 1);
        assert_eq!(variadic.max, Some(3));
        assert!(streaming.session_dependent);
        assert!(!streaming.deterministic);
        assert_eq!(streaming.nullability, NullabilityHandling::DeclaredOutput);
        assert_eq!(streaming.implementation["rust"], "example_impl");
        assert!(streaming.ordered);
        assert_eq!(streaming.max_set, Some(3));
        assert_eq!(streaming.return_type.to_string(), "i64?");
        let partition = file
            .extension()
            .get_window_function("example:fp64")
            .unwrap();
        assert_eq!(partition.window_type, WindowType::Partition);
        assert_eq!(partition.return_type.to_string(), "fp64");
    }

    #[test]
    fn rejects_empty_implementations() {
        assert!(matches!(
            ExtensionFile::read_from_str(
                "urn: extension:example.com:windows
window_functions:
  - name: empty
    impls: []
"
            ),
            Err(SimpleExtensionsError::WindowFunctionError(
                WindowFunctionError::NoImplementations { name }
            )) if name == "empty"
        ));
    }

    #[test]
    fn validates_maxset_before_skipping_unsupported_returns() {
        let unsupported = "      - return: {field: i64}\n";
        for value in ["-1", "2.5", "9007199254740993"] {
            let invalid = format!("      - return: i64\n        maxset: {value}\n");
            for overloads in [
                format!("{unsupported}{invalid}"),
                format!("{invalid}{unsupported}"),
            ] {
                let yaml = format!(
                    "urn: extension:example.com:windows
window_functions:
  - name: example
    impls:
{overloads}"
                );
                assert!(
                    matches!(
                        ExtensionFile::read_from_str(&yaml),
                        Err(SimpleExtensionsError::WindowFunctionError(
                            WindowFunctionError::FunctionError(
                                AggregateFunctionError::InvalidMaxSet { .. }
                            )
                        ))
                    ),
                    "maxset: {value}"
                );
            }
        }
    }

    #[test]
    fn skips_functions_with_unsupported_returns() {
        let file = ExtensionFile::read_from_str(
            "urn: extension:example.com:windows
window_functions:
  - name: unsupported
    impls:
      - return: {field: i64}
  - name: supported
    impls:
      - return: i64
",
        )
        .unwrap();
        assert!(
            file.extension()
                .get_window_function("unsupported:")
                .is_none()
        );
        assert!(file.extension().get_window_function("supported:").is_some());
        assert_eq!(file.extension().window_functions().count(), 1);
    }

    #[test]
    fn rejects_invalid_return_types() {
        use super::super::scalar_functions::ScalarFunctionError;
        use super::super::types::ExtensionTypeError;
        assert!(matches!(
            ExtensionFile::read_from_str(
                "urn: extension:example.com:windows
window_functions:
  - name: example
    impls:
      - return: nonexistent
"
            ),
            Err(SimpleExtensionsError::WindowFunctionError(
                WindowFunctionError::FunctionError(AggregateFunctionError::FunctionError(
                    ScalarFunctionError::TypeError(ExtensionTypeError::UnknownTypeName { .. })
                ))
            ))
        ));
    }

    #[test]
    fn validates_custom_type_references() {
        for declaration in [
            "args: [{value: u!missing}]\n        return: i64",
            "return: u!missing",
        ] {
            let yaml = format!(
                "urn: extension:example.com:windows
window_functions:
  - name: example
    impls:
      - {declaration}
"
            );
            assert!(matches!(
                ExtensionFile::read_from_str(&yaml),
                Err(SimpleExtensionsError::UnresolvedTypeReference { type_name }) if type_name == "missing"
            ));
        }
    }
}
