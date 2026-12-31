// SPDX-License-Identifier: Apache-2.0

//! Rustic types for validating and working with Substrait simple extensions.
//!
//! The raw YAML structs live in [`crate::text::simple_extensions`].  This
//! module parses those values into the typed representations used by this
//! crate:
//! * [`ExtensionFile`] – a fully validated extension document (URN plus its
//!   definitions).
//! * [`SimpleExtensions`] – the validated objects declared by a single
//!   extension file.
//! * [`CustomType`] / [`Type`] – type definitions and type expressions.
//! * [`ScalarFunctionVariant`] – parsed scalar function implementations, one per signature.
//! * [`AggregateFunctionVariant`] – parsed aggregate function implementations, one per signature.
//! * [`WindowFunctionVariant`] – parsed window function implementations, one per signature.
//! * [`Registry`] – a reusable lookup structure that stores validated extension
//!   files and exposes typed access to their contents.

use thiserror::Error;

mod aggregate_functions;
pub mod argument;
mod boolean_expr;
mod extensions;
mod file;
mod registry;
mod return_type;
mod scalar_functions;
mod type_parser;
mod types;
mod window_functions;

pub use aggregate_functions::AggregateFunctionVariant;
pub use boolean_expr::{BooleanExpr, ComparisonOp};
pub use extensions::SimpleExtensions;
pub use file::ExtensionFile;
pub use registry::Registry;
pub use return_type::{Assignment, AssignmentValue, ReturnType};
pub use scalar_functions::{NullabilityHandling, Options, ScalarFunctionVariant, VariadicBehavior};
pub use type_parser::TypeParseError;
pub use types::{
    BinaryOp, CustomType, ExtensionTypeError, IntegerParameter, NumericFunction, Type, TypeKind,
    TypeParameter,
};
pub use window_functions::{WindowFunctionVariant, WindowType};

use crate::urn::Urn;
use argument::ArgumentsItem;

/// Errors for converting from YAML to [SimpleExtensions].
#[derive(Debug, Error)]
pub enum SimpleExtensionsError {
    /// Duplicate URNs in the registry
    #[error("duplicate URNs in the registry: {0}")]
    DuplicateUrn(Urn),
    /// Extension type error
    #[error("Extension type error: {0}")]
    ExtensionTypeError(#[from] ExtensionTypeError),
    /// Scalar function error
    #[error("Scalar function error: {0}")]
    ScalarFunctionError(#[from] scalar_functions::ScalarFunctionError),
    /// Aggregate function error
    #[error("Aggregate function error: {0}")]
    AggregateFunctionError(#[from] aggregate_functions::AggregateFunctionError),
    /// Window function error
    #[error("Window function error: {0}")]
    WindowFunctionError(#[from] window_functions::WindowFunctionError),
    /// Failed to parse SimpleExtensions YAML
    #[error("YAML parse error: {0}")]
    YamlParse(#[from] serde_yaml::Error),
    /// I/O error while reading extension content
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Invalid URN provided
    #[error("invalid urn")]
    InvalidUrn(#[from] crate::urn::InvalidUrn),
    /// Unresolved type reference in structure field
    #[error("Type '{type_name}' referenced in structure not found")]
    UnresolvedTypeReference {
        /// The type name that could not be resolved
        type_name: String,
        // TODO: the location in the file where this came from would be nice
    },
    /// Duplicate type definition within the same extension
    #[error("duplicate type definition for `{name}`")]
    DuplicateTypeName {
        /// The repeated type name
        name: String,
    },
    /// Two function implementations in the same extension share a signature
    #[error("duplicate function signature `{signature}`")]
    DuplicateFunctionSignature {
        /// The repeated function signature, such as `add:i32_i32`
        signature: String,
    },
}

/// The signature of a function implementation, such as `add:i32_i32`.
///
/// See <https://substrait.io/extensions/#function-signature>.
fn function_signature(name: &str, args: &[ArgumentsItem]) -> String {
    let argument_signature = args
        .iter()
        .map(ArgumentsItem::short_name)
        .collect::<Vec<_>>()
        .join("_");
    format!("{name}:{argument_signature}")
}
