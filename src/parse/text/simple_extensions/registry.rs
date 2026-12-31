// SPDX-License-Identifier: Apache-2.0

//! Substrait Extension Registry
//!
//! This module provides registries for Substrait extensions:
//! - **Global Registry**: Immutable, reusable across plans, URI+name based lookup
//! - **Local Registry**: Per-plan, anchor-based, references Global Registry (TODO)
//!
//! Type definitions and scalar, aggregate, and window function implementations are supported.
//!
//! This module is only available when the `parse` feature is enabled.

use std::collections::{HashMap, hash_map::Entry};

use super::{ExtensionFile, SimpleExtensions, SimpleExtensionsError, types::CustomType};
use crate::urn::Urn;

/// Extension Registry that manages Substrait extensions
///
/// This registry is immutable and reusable across multiple plans.
/// It provides URN + name based lookup for extension types and URN + signature based
/// lookup for scalar, aggregate, and window function implementations.
#[derive(Debug)]
pub struct Registry {
    /// Pre-validated extension files
    extensions: HashMap<Urn, SimpleExtensions>,
}

impl Registry {
    /// Create a new Global Registry from validated extension files.
    ///
    /// Any duplicate URNs will raise an error.
    pub fn new<I: IntoIterator<Item = ExtensionFile>>(
        extensions: I,
    ) -> Result<Self, SimpleExtensionsError> {
        let mut map = HashMap::new();
        for ExtensionFile { urn, extension } in extensions {
            match map.entry(urn.clone()) {
                Entry::Occupied(_) => return Err(SimpleExtensionsError::DuplicateUrn(urn)),
                Entry::Vacant(entry) => {
                    entry.insert(extension);
                }
            }
        }
        Ok(Self { extensions: map })
    }

    /// Get an iterator over all extension files in this registry
    pub fn extensions(&self) -> impl Iterator<Item = (&Urn, &SimpleExtensions)> {
        self.extensions.iter()
    }

    /// Create a Global Registry from the built-in core extensions.
    #[cfg(feature = "extensions")]
    pub fn from_core_extensions() -> Self {
        use crate::extensions::EXTENSIONS;

        // Parse the core extensions from the raw extensions format to the parsed format
        let extensions: HashMap<Urn, SimpleExtensions> = EXTENSIONS
            .iter()
            .map(|(orig_urn, simple_extensions)| {
                let ExtensionFile { urn, extension } = ExtensionFile::create(simple_extensions.clone())
                    .unwrap_or_else(|err| panic!("Core extensions should be valid, but failed to create extension file for {orig_urn}: {err}"));
                debug_assert_eq!(orig_urn, &urn);
                (urn, extension)
            })
            .collect();

        Self { extensions }
    }

    fn get_extension(&self, urn: &Urn) -> Option<&SimpleExtensions> {
        self.extensions.get(urn)
    }

    /// Get a type by URN and name
    pub fn get_type(&self, urn: &Urn, name: &str) -> Option<&CustomType> {
        self.get_extension(urn)?.get_type(name)
    }

    /// Get a scalar function implementation by URN and function signature,
    /// such as `add:i32_i32`.
    pub fn get_scalar_function(
        &self,
        urn: &Urn,
        signature: &str,
    ) -> Option<&super::ScalarFunctionVariant> {
        self.get_extension(urn)?.get_scalar_function(signature)
    }

    /// Get an iterator over the implementations of a scalar function by URN and name.
    pub fn scalar_function_overloads<'a>(
        &'a self,
        urn: &Urn,
        name: &'a str,
    ) -> impl Iterator<Item = &'a super::ScalarFunctionVariant> {
        self.get_extension(urn)
            .into_iter()
            .flat_map(move |extension| extension.scalar_function_overloads(name))
    }

    /// Get an aggregate function implementation by URN and function signature,
    /// such as `avg:fp64`.
    pub fn get_aggregate_function(
        &self,
        urn: &Urn,
        signature: &str,
    ) -> Option<&super::AggregateFunctionVariant> {
        self.get_extension(urn)?.get_aggregate_function(signature)
    }

    /// Get an iterator over the implementations of an aggregate function by URN and name.
    pub fn aggregate_function_overloads<'a>(
        &'a self,
        urn: &Urn,
        name: &'a str,
    ) -> impl Iterator<Item = &'a super::AggregateFunctionVariant> {
        self.get_extension(urn)
            .into_iter()
            .flat_map(move |extension| extension.aggregate_function_overloads(name))
    }

    /// Get a window function implementation by URN and signature, such as `ntile:i64`.
    pub fn get_window_function(
        &self,
        urn: &Urn,
        signature: &str,
    ) -> Option<&super::WindowFunctionVariant> {
        self.get_extension(urn)?.get_window_function(signature)
    }

    /// Get an iterator over the implementations of a window function by URN and name.
    pub fn window_function_overloads<'a>(
        &'a self,
        urn: &Urn,
        name: &'a str,
    ) -> impl Iterator<Item = &'a super::WindowFunctionVariant> {
        self.get_extension(urn)
            .into_iter()
            .flat_map(move |extension| extension.window_function_overloads(name))
    }
}

#[cfg(test)]
mod tests {
    use super::{ExtensionFile, Registry};
    use crate::parse::text::simple_extensions::{
        SimpleExtensionsError, argument::ArgumentsItemError, scalar_functions::ScalarFunctionError,
        types::ExtensionTypeError,
    };
    use crate::text::simple_extensions::{SimpleExtensions, SimpleExtensionsTypesItem};
    use crate::urn::Urn;
    use std::str::FromStr;

    fn extension_file(urn: &str, type_names: &[&str]) -> ExtensionFile {
        let types = type_names
            .iter()
            .map(|name| SimpleExtensionsTypesItem {
                name: (*name).to_string(),
                deprecated: None,
                description: None,
                metadata: Default::default(),
                parameters: None,
                structure: None,
                variadic: None,
            })
            .collect();

        let raw = SimpleExtensions {
            scalar_functions: vec![],
            aggregate_functions: vec![],
            window_functions: vec![],
            table_functions: vec![],
            dependencies: Default::default(),
            description: None,
            metadata: Default::default(),
            type_variations: vec![],
            types,
            urn: urn.to_string(),
        };

        ExtensionFile::create(raw).expect("valid extension file")
    }

    #[test]
    fn test_registry_iteration() {
        let urns = vec![
            "extension:example.com:first",
            "extension:example.com:second",
        ];
        let registry =
            Registry::new(urns.iter().map(|&urn| extension_file(urn, &["type"]))).unwrap();

        let collected: Vec<&Urn> = registry.extensions().map(|(urn, _)| urn).collect();
        assert_eq!(collected.len(), 2);
        for urn in urns {
            assert!(
                collected
                    .iter()
                    .any(|candidate| candidate.to_string() == urn)
            );
        }
    }

    #[test]
    fn test_type_lookup() {
        let urn = Urn::from_str("extension:example.com:test").unwrap();
        let registry =
            Registry::new(vec![extension_file(&urn.to_string(), &["test_type"])]).unwrap();
        let other_urn = Urn::from_str("extension:example.com:other").unwrap();

        let cases = vec![
            (&urn, "test_type", true),
            (&urn, "missing", false),
            (&other_urn, "test_type", false),
        ];

        for (query_urn, type_name, expected) in cases {
            assert_eq!(
                registry.get_type(query_urn, type_name).is_some(),
                expected,
                "unexpected lookup result for {query_urn}:{type_name}"
            );
        }
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_from_core_extensions() {
        let registry = Registry::from_core_extensions();
        assert!(registry.extensions().count() > 0);

        // Test that functions_geometry.yaml loaded correctly with its geometry type
        let urn = Urn::from_str("extension:io.substrait:functions_geometry").unwrap();
        let core_extension = registry
            .get_extension(&urn)
            .expect("Should find functions_geometry extension");

        let geometry_type = core_extension.get_type("geometry");
        assert!(
            geometry_type.is_some(),
            "Should find 'geometry' type in functions_geometry extension"
        );

        // Also test the registry's get_type method with the actual URN
        let type_via_registry = registry.get_type(&urn, "geometry");
        assert!(type_via_registry.is_some());

        // `unsigned_integers` was added to the catalog in Substrait v0.101.0.
        let unsigned_integers_urn =
            Urn::from_str("extension:io.substrait:unsigned_integers").unwrap();
        assert!(
            registry.get_extension(&unsigned_integers_urn).is_some(),
            "unsigned_integers should be a core extension"
        );
    }

    #[test]
    fn test_unknown_type_without_prefix_fails() {
        use crate::text::simple_extensions;

        // Function that references a type without u! prefix - should fail with UnknownTypeName
        let invalid_extension = SimpleExtensions {
            scalar_functions: vec![simple_extensions::ScalarFunction {
                name: "bad_function".to_string(),
                description: None,
                metadata: Default::default(),
                deprecated: None,
                impls: vec![simple_extensions::ScalarFunctionImplsItem {
                    args: None,
                    deprecated: None,
                    description: None,
                    options: None,
                    variadic: None,
                    session_dependent: None,
                    deterministic: None,
                    nullability: None,
                    return_: simple_extensions::ReturnValue(simple_extensions::Type::String(
                        "point".to_string(), // Missing u! prefix - this is an error, not NYI
                    )),
                    implementation: None,
                }],
            }],
            aggregate_functions: vec![],
            window_functions: vec![],
            table_functions: vec![],
            dependencies: Default::default(),
            description: None,
            metadata: Default::default(),
            type_variations: vec![],
            types: vec![],
            urn: "extension:example.com:invalid".to_string(),
        };

        let result = ExtensionFile::create(invalid_extension);
        assert!(
            result.is_err(),
            "Should fail when type is missing u! prefix"
        );

        match result {
            Err(SimpleExtensionsError::ScalarFunctionError(ScalarFunctionError::TypeError(
                ExtensionTypeError::UnknownTypeName { name },
            ))) => {
                assert_eq!(name, "point");
            }
            other => panic!("Expected UnknownTypeName error, got {:?}", other),
        }
    }

    /// Helper to create a minimal extension with a scalar function returning a custom type
    fn extension_with_custom_type_reference(
        urn: &str,
        function_name: &str,
        return_type: &str,
        defined_types: Vec<&str>,
    ) -> SimpleExtensions {
        use crate::text::simple_extensions;

        SimpleExtensions {
            scalar_functions: vec![simple_extensions::ScalarFunction {
                name: function_name.to_string(),
                description: None,
                metadata: Default::default(),
                deprecated: None,
                impls: vec![simple_extensions::ScalarFunctionImplsItem {
                    args: None,
                    deprecated: None,
                    description: None,
                    options: None,
                    variadic: None,
                    session_dependent: None,
                    deterministic: None,
                    nullability: None,
                    return_: simple_extensions::ReturnValue(simple_extensions::Type::String(
                        return_type.to_string(),
                    )),
                    implementation: None,
                }],
            }],
            aggregate_functions: vec![],
            window_functions: vec![],
            table_functions: vec![],
            dependencies: Default::default(),
            description: None,
            metadata: Default::default(),
            type_variations: vec![],
            types: defined_types
                .into_iter()
                .map(|name| SimpleExtensionsTypesItem {
                    name: name.to_string(),
                    deprecated: None,
                    description: None,
                    metadata: Default::default(),
                    parameters: None,
                    structure: None,
                    variadic: None,
                })
                .collect(),
            urn: urn.to_string(),
        }
    }

    #[test]
    fn test_custom_type_reference_valid() {
        let extension = extension_with_custom_type_reference(
            "extension:example.com:valid",
            "get_point",
            "u!point",
            vec!["point"],
        );

        let result = ExtensionFile::create(extension);
        assert!(
            result.is_ok(),
            "Should succeed when referenced type exists with u! prefix"
        );
    }

    #[test]
    fn test_custom_type_reference_missing() {
        let extension = extension_with_custom_type_reference(
            "extension:example.com:invalid",
            "get_rectangle",
            "u!rectangle",
            vec![], // rectangle type not defined
        );

        let result = ExtensionFile::create(extension);
        assert!(
            result.is_err(),
            "Should fail when referenced type doesn't exist"
        );

        match result {
            Err(SimpleExtensionsError::UnresolvedTypeReference { type_name }) => {
                assert_eq!(type_name, "rectangle");
            }
            other => panic!("Expected UnresolvedTypeReference error, got {:?}", other),
        }
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_core_functions_with_variable_returns() {
        let registry = Registry::from_core_extensions();
        let urn = Urn::from_str("extension:io.substrait:functions_comparison").unwrap();
        for name in ["coalesce", "nullif"] {
            assert!(
                registry
                    .scalar_function_overloads(&urn, name)
                    .next()
                    .is_some(),
                "{name} should not be skipped because of its variable return type"
            );
        }
    }

    #[test]
    fn test_numbered_variable_returns() {
        use super::super::{Type, TypeKind, argument::ArgumentsItem};

        for (return_type, id, nullable) in [("any1", 1, false), ("any2?", 2, true)] {
            let yaml = format!(
                r#"urn: extension:example.com:variables
scalar_functions:
  - name: identity
    impls:
      - args:
          - value: {return_type}
        return: {return_type}
"#
            );
            let file = ExtensionFile::read_from_str(yaml).unwrap();
            let urn = file.urn().clone();
            let registry = Registry::new(vec![file]).unwrap();
            let function = registry
                .scalar_function_overloads(&urn, "identity")
                .next()
                .unwrap();
            assert_eq!(
                function.return_type,
                Type {
                    kind: TypeKind::Variable { id },
                    nullable
                }
                .into()
            );

            let ArgumentsItem::ValueArgument(argument) = function.args[0].clone() else {
                panic!("expected value argument");
            };
            let raw: crate::text::simple_extensions::ValueArg = argument.into();
            assert_eq!(
                raw.value,
                crate::text::simple_extensions::Type::String(return_type.to_string())
            );
        }
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_core_functions_with_numeric_parameter_returns() {
        let registry = Registry::from_core_extensions();
        let urn = Urn::from_str("extension:io.substrait:functions_string").unwrap();
        for name in ["lower", "upper"] {
            assert!(
                registry
                    .scalar_function_overloads(&urn, name)
                    .next()
                    .is_some(),
                "{name} should not be skipped because of its named numeric parameters"
            );
        }
    }

    #[test]
    fn test_numeric_parameter_returns() {
        use super::super::{IntegerParameter, Type, TypeKind};

        let yaml = r#"urn: extension:example.com:numeric_parameters
scalar_functions:
  - name: upper
    impls:
      - args:
          - value: varchar<L>
        return: varchar<L>
"#;
        let file = ExtensionFile::read_from_str(yaml).unwrap();
        let urn = file.urn().clone();
        let registry = Registry::new(vec![file]).unwrap();
        let function = registry
            .scalar_function_overloads(&urn, "upper")
            .next()
            .unwrap();
        assert_eq!(
            function.return_type,
            Type::new(
                TypeKind::VarChar {
                    length: IntegerParameter::Variable("L".to_string()),
                },
                false
            )
            .into()
        );
    }

    /// The grammar only lexes single-digit `anyN` as a type variable, so
    /// `any12` is an ordinary named parameter like `P`. This changes if
    /// https://github.com/substrait-io/substrait/issues/1335 is adopted.
    #[test]
    fn test_multi_digit_any_names_are_named_numeric_parameters() {
        use super::super::{IntegerParameter, Type, TypeKind};

        for name in ["any12", "ANY12"] {
            let yaml = format!(
                r#"urn: extension:example.com:numeric_parameters
scalar_functions:
  - name: decimal_identity
    impls:
      - return: decimal<{name}, 0>
"#
            );
            let file = ExtensionFile::read_from_str(yaml).unwrap();
            let urn = file.urn().clone();
            let registry = Registry::new(vec![file]).unwrap();
            let function = registry
                .scalar_function_overloads(&urn, "decimal_identity")
                .next()
                .unwrap();
            assert_eq!(
                function.return_type,
                Type::new(
                    TypeKind::Decimal {
                        precision: IntegerParameter::Variable(name.to_string()),
                        scale: IntegerParameter::Literal(0),
                    },
                    false
                )
                .into(),
                "{name}"
            );
        }
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_core_function_with_nested_symbolic_return() {
        use super::super::{IntegerParameter, Type, TypeKind};

        let registry = Registry::from_core_extensions();
        let urn = Urn::from_str("extension:io.substrait:functions_string").unwrap();
        let function = registry
            .get_scalar_function(&urn, "regexp_match_substring_all:vchar_vchar_i64_i64")
            .expect("regexp_match_substring_all should not be skipped because it returns List<varchar<L1>>");
        assert_eq!(
            function.return_type,
            Type::list(
                Type::new(
                    TypeKind::VarChar {
                        length: IntegerParameter::Variable("L1".to_string()),
                    },
                    false,
                ),
                false,
            )
            .into()
        );
    }

    #[test]
    fn test_function_type_returns() {
        use super::super::{Type, TypeKind};

        let yaml = r#"urn: extension:example.com:function_types
scalar_functions:
  - name: transform_values
    impls:
      - args:
          - value: func<any1 -> any2>
            name: transformer
        return: func<any1 -> any2>
"#;
        let file = ExtensionFile::read_from_str(yaml).unwrap();
        let urn = file.urn().clone();
        let registry = Registry::new(vec![file]).unwrap();
        let function = registry
            .scalar_function_overloads(&urn, "transform_values")
            .next()
            .unwrap();
        assert_eq!(
            function.return_type,
            Type::new(
                TypeKind::Func {
                    parameters: vec![Type::new(TypeKind::Variable { id: 1 }, false)],
                    return_type: Box::new(Type::new(TypeKind::Variable { id: 2 }, false)),
                },
                false,
            )
            .into()
        );
    }

    #[test]
    fn test_nested_return_preserves_object_arguments() {
        use super::super::{Type, TypeKind, argument::ArgumentsItem};
        use crate::text::simple_extensions as raw;

        let yaml = r#"urn: extension:example.com:nested
scalar_functions:
  - name: wrap_field
    impls:
      - args:
          - value: {field: any1}
        return: list<any1>
"#;
        let file = ExtensionFile::read_from_str(yaml).unwrap();
        let urn = file.urn().clone();
        let registry = Registry::new(vec![file]).unwrap();
        let function = registry
            .scalar_function_overloads(&urn, "wrap_field")
            .next()
            .unwrap();
        assert_eq!(
            function.return_type,
            Type::list(Type::new(TypeKind::Variable { id: 1 }, false), false).into()
        );
        let ArgumentsItem::ValueArgument(argument) = function.args[0].clone() else {
            panic!("expected value argument");
        };
        let argument: raw::ValueArg = argument.into();
        let raw::Type::Object(fields) = argument.value else {
            panic!("expected object-form type to be preserved");
        };
        assert_eq!(
            fields["field"],
            serde_json::Value::String("any1".to_string())
        );
    }

    #[test]
    fn test_missing_symbolic_type_reference() {
        let raw = extension_with_custom_type_reference(
            "extension:example.com:missing",
            "wrap",
            "list<u!missing<any1>>",
            vec![],
        );
        assert!(matches!(
            ExtensionFile::create(raw),
            Err(SimpleExtensionsError::UnresolvedTypeReference { type_name }) if type_name == "missing"
        ));
    }

    #[test]
    fn test_get_scalar_function_by_signature() {
        let yaml = r#"urn: extension:example.com:signatures
scalar_functions:
  - name: example
    impls:
      - args:
          - options: [FIRST, SECOND]
          - type: any1
          - value: decimal?<P1, S1>
          - value: {field: i32}
        return: i32
      - args:
          - value: varchar<L1>
        variadic:
          min: 1
        return: i64
      - return: boolean
"#;
        let file = ExtensionFile::read_from_str(yaml).unwrap();
        let urn = file.urn().clone();
        let registry = Registry::new(vec![file]).unwrap();
        let return_type = |signature| {
            registry
                .get_scalar_function(&urn, signature)
                .map(|function| function.return_type.to_string())
        };

        assert_eq!(
            return_type("example:req_type_dec_struct").as_deref(),
            Some("i32")
        );
        assert_eq!(return_type("example:vchar").as_deref(), Some("i64"));
        assert_eq!(return_type("example:").as_deref(), Some("boolean"));
        assert_eq!(return_type("example"), None);
        assert_eq!(return_type("example:vchar_vchar"), None);
        assert_eq!(return_type("missing:vchar"), None);
        assert_eq!(
            registry.scalar_function_overloads(&urn, "example").count(),
            3
        );
    }

    #[test]
    fn test_duplicate_scalar_function_signatures_are_rejected() {
        let same_function = r#"urn: extension:example.com:duplicates
scalar_functions:
  - name: example
    impls:
      - args:
          - value: varchar<L1>
        return: i32
      - args:
          - value: varchar<10>
        return: i64
"#;
        let repeated_name = r#"urn: extension:example.com:duplicates
scalar_functions:
  - name: example
    impls:
      - args:
          - value: i32
        return: i32
  - name: example
    impls:
      - args:
          - value: i32?
        return: i32
"#;
        for yaml in [same_function, repeated_name] {
            assert!(matches!(
                ExtensionFile::read_from_str(yaml),
                Err(SimpleExtensionsError::DuplicateFunctionSignature { signature })
                    if signature == "example:vchar" || signature == "example:i32"
            ));
        }
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_core_scalar_function_signatures() {
        let registry = Registry::from_core_extensions();
        for (urn, signature) in [
            ("functions_arithmetic", "add:i32_i32"),
            ("functions_string", "concat:vchar"),
            ("functions_datetime", "extract:req_pts"),
            ("functions_geometry", "make_line:u!geometry_u!geometry"),
        ] {
            let urn = Urn::from_str(&format!("extension:io.substrait:{urn}")).unwrap();
            assert!(
                registry.get_scalar_function(&urn, signature).is_some(),
                "{signature}"
            );
        }
    }

    #[test]
    fn test_get_aggregate_function_by_signature() {
        let yaml = r#"urn: extension:example.com:aggregates
scalar_functions:
  - name: example
    impls:
      - args:
          - value: i32
        return: i32
aggregate_functions:
  - name: example
    impls:
      - args:
          - value: i64
        decomposable: MANY
        intermediate: struct<i64, i64>
        return: fp64
      - args:
          - value: string
        ordered: true
        maxset: 1
        return: string
"#;
        let file = ExtensionFile::read_from_str(yaml).unwrap();
        let urn = file.urn().clone();
        let registry = Registry::new(vec![file]).unwrap();

        let decomposable = registry
            .get_aggregate_function(&urn, "example:i64")
            .unwrap();
        assert_eq!(decomposable.return_type.to_string(), "fp64");
        assert!(!decomposable.ordered);

        let ordered = registry
            .get_aggregate_function(&urn, "example:str")
            .unwrap();
        assert!(ordered.ordered);
        assert_eq!(ordered.max_set, Some(1));

        assert!(
            registry
                .get_aggregate_function(&urn, "example:i32")
                .is_none()
        );
        assert!(registry.get_scalar_function(&urn, "example:i64").is_none());
        assert_eq!(
            registry
                .aggregate_function_overloads(&urn, "example")
                .count(),
            2
        );
    }

    #[test]
    fn test_duplicate_aggregate_signatures_are_rejected() {
        let yaml = r#"urn: extension:example.com:duplicates
aggregate_functions:
  - name: example
    impls:
      - args:
          - value: i32
        return: i64
      - args:
          - value: i32?
        decomposable: MANY
        intermediate: i64
        return: i64
"#;
        assert!(matches!(
            ExtensionFile::read_from_str(yaml),
            Err(SimpleExtensionsError::DuplicateFunctionSignature { signature })
                if signature == "example:i32"
        ));
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_core_aggregate_function_signatures() {
        let registry = Registry::from_core_extensions();
        let urn = |name: &str| Urn::from_str(&format!("extension:io.substrait:{name}")).unwrap();

        for (name, signature) in [
            ("functions_arithmetic", "avg:fp64"),
            ("functions_aggregate_generic", "count:any"),
            ("functions_aggregate_generic", "count:"),
        ] {
            assert!(
                registry
                    .get_aggregate_function(&urn(name), signature)
                    .is_some(),
                "{signature}"
            );
        }

        for (name, signature) in [
            ("functions_arithmetic", "quantile:req_req_i64_any"),
            ("functions_string", "string_agg:str_str"),
        ] {
            let function = registry
                .get_aggregate_function(&urn(name), signature)
                .unwrap_or_else(|| panic!("{signature}"));
            assert!(function.ordered, "{signature}");
        }
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_core_aggregate_declarations_parse_without_skipping() {
        for (urn, raw) in crate::extensions::EXTENSIONS.iter() {
            let file = ExtensionFile::create(raw.clone()).unwrap();
            let expected: usize = raw
                .aggregate_functions
                .iter()
                .map(|function| function.impls.len())
                .sum();
            assert_eq!(
                file.extension().aggregate_functions().count(),
                expected,
                "{urn}"
            );
        }
    }

    fn window_registry() -> (Registry, Urn) {
        let file = ExtensionFile::read_from_str(
            "urn: extension:example.com:windows
window_functions:
  - name: example
    impls:
      - args: [{value: i32}]
        return: i64
      - args: [{value: i64}]
        return: i64
",
        )
        .unwrap();
        let urn = file.urn().clone();
        (Registry::new(vec![file]).unwrap(), urn)
    }

    #[test]
    fn test_get_window_function_by_signature() {
        let (registry, urn) = window_registry();
        let function = registry.get_window_function(&urn, "example:i64").unwrap();
        assert_eq!(function.signature(), "example:i64");
    }

    #[test]
    fn test_window_function_overloads() {
        let (registry, urn) = window_registry();
        let mut signatures: Vec<_> = registry
            .window_function_overloads(&urn, "example")
            .map(|function| function.signature())
            .collect();
        signatures.sort();
        assert_eq!(signatures, ["example:i32", "example:i64"]);
    }

    #[test]
    fn test_unknown_window_function_signature() {
        let (registry, urn) = window_registry();
        assert!(registry.get_window_function(&urn, "example:str").is_none());
    }

    #[test]
    fn test_unknown_window_function_name() {
        let (registry, urn) = window_registry();
        assert!(
            registry
                .window_function_overloads(&urn, "missing")
                .next()
                .is_none()
        );
    }

    #[test]
    fn test_unknown_window_function_extension() {
        let (registry, _) = window_registry();
        let unknown = Urn::from_str("extension:example.com:missing").unwrap();
        assert!(
            registry
                .get_window_function(&unknown, "example:i64")
                .is_none()
        );
        assert!(
            registry
                .window_function_overloads(&unknown, "example")
                .next()
                .is_none()
        );
    }

    #[test]
    fn test_window_functions_are_separate_from_other_kinds() {
        let (registry, urn) = window_registry();
        assert!(registry.get_scalar_function(&urn, "example:i64").is_none());
        assert!(
            registry
                .get_aggregate_function(&urn, "example:i64")
                .is_none()
        );
    }

    #[test]
    fn test_duplicate_window_signatures_are_rejected() {
        let yaml = "urn: extension:example.com:windows
window_functions:
  - name: example
    impls:
      - args: [{value: i32}]
        return: i64
        window_type: STREAMING
      - args: [{value: i32?}]
        return: i64
        window_type: PARTITION
";
        assert!(matches!(
            ExtensionFile::read_from_str(yaml),
            Err(SimpleExtensionsError::DuplicateFunctionSignature { signature })
                if signature == "example:i32"
        ));
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_core_window_function_signatures() {
        let registry = Registry::from_core_extensions();
        let urn = Urn::from_str("extension:io.substrait:functions_arithmetic").unwrap();
        for signature in [
            "row_number:",
            "rank:",
            "ntile:i32",
            "ntile:i64",
            "first_value:any",
        ] {
            let function = registry
                .get_window_function(&urn, signature)
                .unwrap_or_else(|| panic!("{signature}"));
            assert_eq!(function.window_type, super::super::WindowType::Partition);
        }
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_core_window_declarations_parse_without_skipping() {
        for (urn, raw) in crate::extensions::EXTENSIONS.iter() {
            let file = ExtensionFile::create(raw.clone()).unwrap();
            let expected: usize = raw
                .window_functions
                .iter()
                .map(|function| function.impls.len())
                .sum();
            assert_eq!(
                file.extension().window_functions().count(),
                expected,
                "{urn}"
            );
        }
    }

    #[test]
    fn test_missing_argument_type_reference() {
        for argument in [
            "value: u!missing",
            "value: list<u!missing>",
            "value: {field: u!missing}",
            "type: u!missing",
        ] {
            let yaml = format!(
                r#"urn: extension:example.com:missing_argument
scalar_functions:
  - name: example
    impls:
      - args:
          - {argument}
        return: i32
"#
            );
            assert!(
                matches!(
                    ExtensionFile::read_from_str(&yaml),
                    Err(SimpleExtensionsError::UnresolvedTypeReference { type_name }) if type_name == "missing"
                ),
                "{argument}"
            );
        }
    }

    #[test]
    fn invalid_argument_type_is_reported() {
        let yaml = r#"urn: extension:example.com:invalid_argument
scalar_functions:
  - name: example
    impls:
      - args:
          - value: varchr<L1>
        return: i32
"#;
        assert!(matches!(
            ExtensionFile::read_from_str(yaml),
            Err(SimpleExtensionsError::ScalarFunctionError(
                ScalarFunctionError::ArgumentError(ArgumentsItemError::InvalidType(_))
            ))
        ));
    }

    #[test]
    fn invalid_return_parameter_is_reported_even_with_a_valid_overload() {
        use super::super::type_parser::TypeParseError;

        for return_type in ["varchar<i32>", "list<1>", "decimal<P = 2, S>"] {
            let yaml = format!(
                r#"urn: extension:example.com:invalid_overload
scalar_functions:
  - name: example
    impls:
      - return: i32
      - return: {return_type}
"#
            );
            assert!(
                matches!(
                    ExtensionFile::read_from_str(&yaml),
                    Err(SimpleExtensionsError::ScalarFunctionError(
                        ScalarFunctionError::TypeError(
                            ExtensionTypeError::InvalidParameterKind { .. }
                        ) | ScalarFunctionError::TypeParseError(TypeParseError::ExpectedInteger(_))
                    ))
                ),
                "{return_type}"
            );
        }
    }

    #[test]
    fn test_unsupported_numeric_returns_are_still_skipped() {
        for return_type in [
            "varchar<unknown(L, 1)>",
            "varchar<L + unknown(S, 6)>",
            "varchar<unknown(P) ? 1 : 2>",
            "unknown(P) ? i32 : i64",
        ] {
            let raw = extension_with_custom_type_reference(
                "extension:example.com:unsupported",
                "unsupported",
                return_type,
                vec![],
            );
            let file = ExtensionFile::create(raw).unwrap();
            assert!(
                file.extension()
                    .scalar_function_overloads("unsupported")
                    .next()
                    .is_none()
            );
        }
    }

    #[test]
    fn functions_with_calls_after_addition_are_retained() {
        let source = "varchar<L + min(S, 6)>";
        let raw = extension_with_custom_type_reference(
            "extension:example.com:numeric_calls",
            "append",
            source,
            vec![],
        );
        let file = ExtensionFile::create(raw).unwrap();
        let function = file
            .extension()
            .scalar_function_overloads("append")
            .next()
            .unwrap();
        assert_eq!(function.return_type.to_string(), source);
    }

    #[test]
    fn multiplication_and_division_returns_are_retained() {
        for return_type in [
            "varchar<L * 2>",
            "decimal<(P + 1) / 2, S>",
            "varchar<L / 0>",
        ] {
            let raw = extension_with_custom_type_reference(
                "extension:example.com:arithmetic",
                "arithmetic",
                return_type,
                vec![],
            );
            let file = ExtensionFile::create(raw).unwrap();
            let function = file
                .extension()
                .scalar_function_overloads("arithmetic")
                .next()
                .unwrap();
            assert_eq!(function.return_type.to_string(), return_type);
        }
    }

    #[test]
    fn integer_parameter_requires_an_argument_name() {
        use super::super::type_parser::TypeParseError;
        use super::super::{IntegerParameter, ReturnType, Type, TypeKind};

        let raw = extension_with_custom_type_reference(
            "extension:example.com:argument_reference",
            "argument_reference",
            "varchar<integer_parameter(length)>",
            vec![],
        );
        let file = ExtensionFile::create(raw).unwrap();
        let function = file
            .extension()
            .scalar_function_overloads("argument_reference")
            .next()
            .unwrap();
        assert_eq!(
            function.return_type,
            ReturnType {
                assignments: vec![],
                return_type: Type::new(
                    TypeKind::VarChar {
                        length: IntegerParameter::ValueArgumentReference {
                            name: "length".into()
                        },
                    },
                    false,
                ),
            },
        );

        let raw = extension_with_custom_type_reference(
            "extension:example.com:invalid_argument_reference",
            "invalid_argument_reference",
            "varchar<integer_parameter(3)>",
            vec![],
        );
        assert!(matches!(
            ExtensionFile::create(raw),
            Err(SimpleExtensionsError::ScalarFunctionError(
                ScalarFunctionError::TypeParseError(TypeParseError::ExpectedArgumentName(_))
            ))
        ));
    }

    #[test]
    fn incorrect_numeric_call_argument_counts_are_reported() {
        use super::super::type_parser::TypeParseError;

        let raw = extension_with_custom_type_reference(
            "extension:example.com:invalid_call",
            "invalid_call",
            "varchar<min(L)>",
            vec![],
        );
        assert!(matches!(
            ExtensionFile::create(raw),
            Err(SimpleExtensionsError::ScalarFunctionError(
                ScalarFunctionError::TypeParseError(TypeParseError::InvalidArgumentCount {
                    function,
                    expected: 2,
                    actual: 1,
                })
            )) if function == "min"
        ));
    }

    #[test]
    fn malformed_addition_returns_are_reported() {
        use super::super::type_parser::TypeParseError;

        let raw = extension_with_custom_type_reference(
            "extension:example.com:malformed",
            "malformed",
            "varchar<L +>",
            vec![],
        );
        assert!(matches!(
            ExtensionFile::create(raw),
            Err(SimpleExtensionsError::ScalarFunctionError(
                ScalarFunctionError::TypeParseError(TypeParseError::Syntax { .. })
            ))
        ));
    }

    #[test]
    fn test_function_with_addition_in_return_type_is_retained() {
        use super::super::{BinaryOp, IntegerParameter, Type, TypeKind};

        let yaml = r#"urn: extension:example.com:numeric_expressions
scalar_functions:
  - name: append_space
    impls:
      - args:
          - name: input
            value: varchar<L>
        return: varchar<L + 1>
"#;
        let file = ExtensionFile::read_from_str(yaml).unwrap();
        let function = file
            .extension()
            .scalar_function_overloads("append_space")
            .next()
            .unwrap();
        let expected = Type::new(
            TypeKind::VarChar {
                length: IntegerParameter::BinaryExpression {
                    op: BinaryOp::Add,
                    left: Box::new(IntegerParameter::Variable("L".into())),
                    right: Box::new(IntegerParameter::Literal(1)),
                },
            },
            false,
        );

        assert_eq!(function.return_type, expected.into());
    }

    #[test]
    fn test_multiline_return_validates_type_references() {
        let raw = extension_with_custom_type_reference(
            "extension:example.com:derivations",
            "derive",
            "precision = min(P + 1, 38)\nmap<varchar<precision>, u!missing>",
            vec![],
        );
        assert!(matches!(ExtensionFile::create(raw),
            Err(SimpleExtensionsError::UnresolvedTypeReference { type_name }) if type_name == "missing"
        ));
    }

    #[test]
    fn nullable_type_assignments_do_not_discard_supported_functions() {
        for return_type in ["T = point?\nlist<T>", "T = (point?)\nlist<T>"] {
            let mut raw = extension_with_custom_type_reference(
                "extension:example.com:unsupported",
                "unsupported",
                return_type,
                vec![],
            );
            let mut supported = raw.scalar_functions[0].clone();
            supported.name = "supported".into();
            supported.impls[0].return_ = crate::text::simple_extensions::ReturnValue(
                crate::text::simple_extensions::Type::String("i32".into()),
            );
            raw.scalar_functions.push(supported);

            let file = ExtensionFile::create(raw).unwrap();
            assert!(
                file.extension()
                    .scalar_function_overloads("unsupported")
                    .next()
                    .is_none(),
                "{return_type}"
            );
            assert!(
                file.extension()
                    .scalar_function_overloads("supported")
                    .next()
                    .is_some(),
                "{return_type}"
            );
        }
    }

    #[test]
    fn unsupported_derivations_do_not_discard_supported_functions() {
        for return_type in [
            "1 > 0 ? i32 : i64",
            "(1 > 0 ? i32 : i64)",
            "T = i32\nlist<T>",
            "T = 1 > 0 ? i32 : i64\nlist<T>",
            "T = 1 > 0 ? (1 > 0 ? i32 : i64) : i64\nlist<T>",
            "T = IF 1 > 0 THEN i32 ELSE i64\nlist<T>",
            "T = IF 1 > 0 THEN (IF 1 > 0 THEN i32 ELSE i64) ELSE i64\nlist<T>",
            "1 > 0 ? (1 > 0 ? i32 : i64) : i64",
            "1 > 0 ? i32 : (1 > 0 ? i32 : i64)",
            "IF 1 > 0 THEN i32 ELSE i64",
            "IF 1 > 0 THEN (IF 1 > 0 THEN i32 ELSE i64) ELSE i64",
            "is_wide = P > 18\ndecimal<18, 0>",
            "B = P > 0 ? Q > 0 : R > 0\ni32",
            "B = IF P > 0 THEN Q > 0 ELSE R > 0\ni32",
            "B = P > 0 ? Q = 1 : Q != 2\ni32",
            "B = IF P > 0 THEN Q = 1 ELSE Q != 2\ni32",
            "B = P > 0 ? Q > 0 AND R > 0 : Q > 0 OR R > 0\ni32",
            "B = IF P > 0 THEN Q > 0 AND R > 0 ELSE Q > 0 OR R > 0\ni32",
            "B = P > 0 ? !(Q > 0) : !(R > 0)\ni32",
            "B = IF P > 0 THEN !(Q > 0) ELSE !(R > 0)\ni32",
            "B = P > 0 ? (Q > 0 ? R = 1 : R = 2) : R = 3\ni32",
            "B = P > 0 ? Q = 1 : unknown(R)\ni32",
            "B = IF P > 0 THEN Q = 1 ELSE unknown(R)\ni32",
            "B = P > 0 ? unknown(R) : Q = 1\ni32",
            "B = IF P > 0 THEN unknown(R) ELSE Q = 1\ni32",
            "B = P > 0 ? (Q = 1 AND unknown(R)) : Q = 2\ni32",
            "B = IF P > 0 THEN (Q = 1 AND unknown(R)) ELSE Q = 2\ni32",
            "T = IF P > 0 THEN i32 ELSE unknown(R)\ni32",
            "T = IF P > 0 THEN unknown(R) ELSE i32\ni32",
            "T = P < 1 ? i32 : unknown(x)\ni32",
            "T = P < 1 ? unknown(x) : i32\ni32",
            "varchar<(P > 1) = (Q > 1) ? 1 : 2>",
            "varchar<(P > 1) != (Q > 1) ? 1 : 2>",
            "varchar<(P AND unknown(R)) ? 1 : 2>",
            "varchar<(unknown(R) AND P) ? 1 : 2>",
            "varchar<(P OR unknown(R)) ? 1 : 2>",
            "varchar<(unknown(R) OR P) ? 1 : 2>",
        ] {
            let mut raw = extension_with_custom_type_reference(
                "extension:example.com:unsupported",
                "unsupported",
                return_type,
                vec![],
            );
            let mut supported = raw.scalar_functions[0].clone();
            supported.name = "supported".into();
            supported.impls[0].return_ = crate::text::simple_extensions::ReturnValue(
                crate::text::simple_extensions::Type::String("i32".into()),
            );
            raw.scalar_functions.push(supported);

            let file = ExtensionFile::create(raw).unwrap();
            assert!(
                file.extension()
                    .scalar_function_overloads("unsupported")
                    .next()
                    .is_none(),
                "{return_type}"
            );
            assert!(
                file.extension()
                    .scalar_function_overloads("supported")
                    .next()
                    .is_some(),
                "{return_type}"
            );
        }
    }

    #[test]
    fn test_multiline_return_is_retained() {
        use super::super::{
            Assignment, AssignmentValue, IntegerParameter, NumericFunction, ReturnType, Type,
            TypeKind,
        };

        let raw = extension_with_custom_type_reference(
            "extension:example.com:derivations",
            "derive",
            "precision = min(P, 38)\ndecimal<precision, 0>",
            vec![],
        );
        let file = ExtensionFile::create(raw).unwrap();
        let function = file
            .extension()
            .scalar_function_overloads("derive")
            .next()
            .unwrap();
        let ReturnType {
            assignments,
            return_type,
        } = &function.return_type;
        let precision = IntegerParameter::Call {
            function: NumericFunction::Min,
            arguments: vec![
                IntegerParameter::Variable("P".into()),
                IntegerParameter::Literal(38),
            ],
        };
        assert_eq!(
            assignments,
            &vec![Assignment {
                name: "precision".into(),
                value: AssignmentValue::Integer(precision)
            }]
        );
        assert_eq!(
            return_type,
            &Type::new(
                TypeKind::Decimal {
                    precision: IntegerParameter::Variable("precision".into()),
                    scale: IntegerParameter::Literal(0),
                },
                false,
            )
        );
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_core_scalar_declarations_parse_without_skipping() {
        use super::super::{ReturnType, Type};
        use crate::text::simple_extensions::{ArgumentsItem, Type as RawType};
        use std::collections::HashMap;

        for (urn, raw) in crate::extensions::EXTENSIONS.iter() {
            let file = ExtensionFile::create(raw.clone()).unwrap();
            let mut expected_counts = HashMap::new();
            for function in &raw.scalar_functions {
                *expected_counts.entry(&function.name).or_insert(0) += function.impls.len();
                for implementation in &function.impls {
                    let RawType::String(source) = &implementation.return_.0 else {
                        panic!("unsupported object return in {urn}/{}", function.name);
                    };
                    ReturnType::parse(source)
                        .unwrap_or_else(|error| panic!("{urn}/{} return: {error}", function.name));
                    for argument in implementation.args.iter().flat_map(|args| &args.0) {
                        let source = match argument {
                            ArgumentsItem::ValueArg(argument) => {
                                let RawType::String(source) = &argument.value else {
                                    panic!(
                                        "unsupported object argument in {urn}/{}",
                                        function.name
                                    );
                                };
                                source
                            }
                            ArgumentsItem::TypeArg(argument) => &argument.type_,
                            ArgumentsItem::EnumerationArg(_) => continue,
                        };
                        Type::parse(source).unwrap_or_else(|error| {
                            panic!("{urn}/{} argument: {error}", function.name)
                        });
                    }
                }
            }
            assert_eq!(
                file.extension().scalar_functions().count(),
                expected_counts.values().sum::<usize>(),
                "{urn}"
            );
            for (name, expected) in expected_counts {
                assert_eq!(
                    file.extension().scalar_function_overloads(name).count(),
                    expected,
                    "{urn}/{name}"
                );
            }
        }
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn test_scalar_function_parses_completely() {
        use super::super::{
            argument::ArgumentsItem,
            scalar_functions::{NullabilityHandling, Options, ScalarFunctionVariant},
            types::*,
        };
        use crate::parse::Parse;
        use crate::text::simple_extensions;
        use std::collections::HashMap;

        let registry = Registry::from_core_extensions();
        let functions_arithmetic_urn =
            Urn::from_str("extension:io.substrait:functions_arithmetic").unwrap();

        let add = registry
            .get_scalar_function(&functions_arithmetic_urn, "add:i8_i8")
            .expect("add:i8_i8 should exist");

        let mut ctx = super::super::extensions::TypeContext::default();
        let expected = ScalarFunctionVariant {
            name: "add".to_string(),
            description: Some("Add two values.".to_string()),
            args: vec![
                ArgumentsItem::ValueArgument(
                    simple_extensions::ValueArg {
                        name: Some("x".to_string()),
                        description: None,
                        value: simple_extensions::Type::String("i8".to_string()),
                        constant: None,
                    }
                    .parse(&mut ctx)
                    .unwrap(),
                ),
                ArgumentsItem::ValueArgument(
                    simple_extensions::ValueArg {
                        name: Some("y".to_string()),
                        description: None,
                        value: simple_extensions::Type::String("i8".to_string()),
                        constant: None,
                    }
                    .parse(&mut ctx)
                    .unwrap(),
                ),
            ],
            options: Options({
                let mut map = HashMap::new();
                map.insert(
                    "overflow".to_string(),
                    vec![
                        "SILENT".to_string(),
                        "SATURATE".to_string(),
                        "ERROR".to_string(),
                    ],
                );
                map
            }),
            variadic: None,
            session_dependent: false,
            deterministic: true,
            nullability: NullabilityHandling::Mirror,
            return_type: Type::new(TypeKind::I8, false).into(),
            implementation: HashMap::new(),
        };

        assert_eq!(add, &expected);
    }
}
