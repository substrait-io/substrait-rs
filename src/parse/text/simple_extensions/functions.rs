// SPDX-License-Identifier: Apache-2.0

//! Function implementations sharing a single signature namespace.

use super::{AggregateFunctionVariant, ScalarFunctionVariant, argument::ArgumentsItem};

/// A function implementation (overload), identified by its [signature](Self::signature).
///
/// All function kinds share a signature namespace within an extension file.
/// Match on this enum to inspect properties specific to a function kind.
#[derive(Clone, Debug, PartialEq)]
pub enum FunctionVariant {
    /// A scalar function implementation.
    Scalar(ScalarFunctionVariant),
    /// An aggregate function implementation.
    Aggregate(AggregateFunctionVariant),
}

impl FunctionVariant {
    /// The function name, without its argument signature.
    pub fn name(&self) -> &str {
        match self {
            Self::Scalar(function) => &function.name,
            Self::Aggregate(function) => &function.name,
        }
    }

    /// This implementation's signature, such as `add:i32_i32` or `avg:fp64`.
    ///
    /// See <https://substrait.io/extensions/#function-signature>.
    pub fn signature(&self) -> String {
        let args = match self {
            Self::Scalar(function) => &function.args,
            Self::Aggregate(function) => &function.args,
        };
        let argument_signature = args
            .iter()
            .map(ArgumentsItem::short_name)
            .collect::<Vec<_>>()
            .join("_");
        format!("{}:{argument_signature}", self.name())
    }

    /// The scalar implementation, if this is a scalar function.
    pub fn as_scalar(&self) -> Option<&ScalarFunctionVariant> {
        match self {
            Self::Scalar(function) => Some(function),
            _ => None,
        }
    }

    /// The aggregate implementation, if this is an aggregate function.
    pub fn as_aggregate(&self) -> Option<&AggregateFunctionVariant> {
        match self {
            Self::Aggregate(function) => Some(function),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::text::simple_extensions::{ExtensionFile, Registry, SimpleExtensionsError};
    use crate::urn::Urn;
    use std::str::FromStr;

    fn extension() -> ExtensionFile {
        ExtensionFile::read_from_str(
            "urn: extension:example.com:functions
scalar_functions:
  - name: example
    impls:
      - args: [{value: i32}]
        return: i32
aggregate_functions:
  - name: example
    impls:
      - args: [{value: i64}]
        return: i64
",
        )
        .unwrap()
    }

    #[test]
    fn looks_up_scalar_by_signature() {
        let file = extension();
        assert!(matches!(
            file.extension().get_function("example:i32"),
            Some(FunctionVariant::Scalar(_))
        ));
    }

    #[test]
    fn looks_up_aggregate_by_signature() {
        let file = extension();
        assert!(matches!(
            file.extension().get_function("example:i64"),
            Some(FunctionVariant::Aggregate(_))
        ));
    }

    #[test]
    fn iterates_all_function_kinds() {
        let file = extension();
        let mut signatures: Vec<_> = file
            .extension()
            .functions()
            .map(FunctionVariant::signature)
            .collect();
        signatures.sort();
        assert_eq!(signatures, ["example:i32", "example:i64"]);
    }

    #[test]
    fn overloads_share_a_name_across_kinds() {
        let file = extension();
        let urn = file.urn().clone();
        let registry = Registry::new([file]).unwrap();
        let mut signatures: Vec<_> = registry
            .function_overloads(&urn, "example")
            .map(FunctionVariant::signature)
            .collect();
        signatures.sort();
        assert_eq!(signatures, ["example:i32", "example:i64"]);
    }

    #[test]
    fn bare_name_is_not_an_exact_signature() {
        let file = extension();
        assert!(file.extension().get_function("example").is_none());
    }

    #[test]
    fn unknown_signature_returns_none() {
        let file = extension();
        let urn = file.urn().clone();
        let registry = Registry::new([file]).unwrap();
        assert!(registry.get_function(&urn, "example:str").is_none());
    }

    #[test]
    fn unknown_name_has_no_overloads() {
        let file = extension();
        let urn = file.urn().clone();
        let registry = Registry::new([file]).unwrap();
        assert!(
            registry
                .function_overloads(&urn, "missing")
                .next()
                .is_none()
        );
    }

    #[test]
    fn unknown_urn_returns_none() {
        let registry = Registry::new([extension()]).unwrap();
        let unknown = Urn::from_str("extension:example.com:unknown").unwrap();
        assert!(registry.get_function(&unknown, "example:i64").is_none());
    }

    #[test]
    fn unknown_urn_has_no_overloads() {
        let registry = Registry::new([extension()]).unwrap();
        let unknown = Urn::from_str("extension:example.com:unknown").unwrap();
        assert!(
            registry
                .function_overloads(&unknown, "example")
                .next()
                .is_none()
        );
    }

    #[test]
    fn rejects_duplicate_signatures_across_kinds() {
        let yaml = "urn: extension:example.com:duplicates
scalar_functions:
  - name: example
    impls:
      - args: [{value: i32}]
        return: i32
aggregate_functions:
  - name: example
    impls:
      - args: [{value: i32?}]
        return: i64
";
        assert!(matches!(
            ExtensionFile::read_from_str(yaml),
            Err(SimpleExtensionsError::DuplicateFunctionSignature { signature }) if signature == "example:i32"
        ));
    }

    #[test]
    fn signatures_are_scoped_to_the_extension_urn() {
        let first = extension();
        let second = ExtensionFile::read_from_str(
            "urn: extension:example.com:other
aggregate_functions:
  - name: example
    impls:
      - args: [{value: i32}]
        return: i64
",
        )
        .unwrap();
        let first_urn = first.urn().clone();
        let second_urn = second.urn().clone();
        let registry = Registry::new([first, second]).unwrap();
        assert!(matches!(
            registry.get_function(&first_urn, "example:i32"),
            Some(FunctionVariant::Scalar(_))
        ));
        assert!(matches!(
            registry.get_function(&second_urn, "example:i32"),
            Some(FunctionVariant::Aggregate(_))
        ));
    }
}
