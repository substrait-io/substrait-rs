// SPDX-License-Identifier: Apache-2.0

//! Validated simple extensions: [`SimpleExtensions`].
//!
//! Type definitions and scalar, aggregate, and window function definitions are supported.

use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use super::{
    ExtensionFile, SimpleExtensionsError,
    aggregate_functions::{AggregateFunctionError, AggregateFunctionVariant},
    scalar_functions::{ScalarFunctionError, ScalarFunctionVariant},
    types::CustomType,
    window_functions::{WindowFunctionError, WindowFunctionVariant},
};
use crate::{
    parse::{Context, Parse},
    text::simple_extensions::SimpleExtensions as RawExtensions,
    urn::Urn,
};

/// The contents (types and functions) in an [`ExtensionFile`](super::file::ExtensionFile).
///
/// This structure stores and provides access to the individual objects defined
/// in an [`ExtensionFile`](super::file::ExtensionFile); [`SimpleExtensions`]
/// represents the contents of an extensions file.
#[derive(Clone, Debug, Default)]
pub struct SimpleExtensions {
    /// Types defined in this extension file
    types: HashMap<String, CustomType>,
    /// Scalar function implementations defined in this extension file, by signature
    scalar_functions: HashMap<String, ScalarFunctionVariant>,
    /// Aggregate function implementations defined in this extension file, by signature
    aggregate_functions: HashMap<String, AggregateFunctionVariant>,
    /// Window function implementations defined in this extension file, by signature
    window_functions: HashMap<String, WindowFunctionVariant>,
}

impl SimpleExtensions {
    /// Add a type to the context. Name must be unique.
    pub fn add_type(&mut self, custom_type: &CustomType) -> Result<(), SimpleExtensionsError> {
        if self.types.contains_key(&custom_type.name) {
            return Err(SimpleExtensionsError::DuplicateTypeName {
                name: custom_type.name.clone(),
            });
        }

        self.types
            .insert(custom_type.name.clone(), custom_type.clone());
        Ok(())
    }

    /// Get a type by name from the context
    pub fn get_type(&self, name: &str) -> Option<&CustomType> {
        self.types.get(name)
    }

    /// Get an iterator over all types in the context
    pub fn types(&self) -> impl Iterator<Item = &CustomType> {
        self.types.values()
    }

    /// Consume the parsed extension and return its types.
    pub(crate) fn into_types(self) -> HashMap<String, CustomType> {
        self.types
    }

    /// Add a scalar function implementation. Its signature must be unique.
    pub(super) fn add_scalar_function(
        &mut self,
        scalar_function: ScalarFunctionVariant,
    ) -> Result<(), SimpleExtensionsError> {
        use std::collections::hash_map::Entry;
        match self.scalar_functions.entry(scalar_function.signature()) {
            Entry::Vacant(entry) => {
                entry.insert(scalar_function);
                Ok(())
            }
            Entry::Occupied(entry) => Err(SimpleExtensionsError::DuplicateFunctionSignature {
                signature: entry.key().clone(),
            }),
        }
    }

    /// Add an aggregate function implementation. Its signature must be unique.
    pub(super) fn add_aggregate_function(
        &mut self,
        aggregate_function: AggregateFunctionVariant,
    ) -> Result<(), SimpleExtensionsError> {
        use std::collections::hash_map::Entry;
        match self
            .aggregate_functions
            .entry(aggregate_function.signature())
        {
            Entry::Vacant(entry) => {
                entry.insert(aggregate_function);
                Ok(())
            }
            Entry::Occupied(entry) => Err(SimpleExtensionsError::DuplicateFunctionSignature {
                signature: entry.key().clone(),
            }),
        }
    }

    /// Get a scalar function implementation by its function signature, such as
    /// `add:i32_i32` or `now:` for an implementation without arguments.
    ///
    /// See <https://substrait.io/extensions/#function-signature>.
    pub fn get_scalar_function(&self, signature: &str) -> Option<&ScalarFunctionVariant> {
        self.scalar_functions.get(signature)
    }

    /// Get an iterator over the implementations of the scalar function with the given name.
    pub fn scalar_function_overloads<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a ScalarFunctionVariant> {
        self.scalar_functions
            .values()
            .filter(move |scalar_function| scalar_function.name == name)
    }

    /// Get an iterator over all scalar function implementations
    pub fn scalar_functions(&self) -> impl Iterator<Item = &ScalarFunctionVariant> {
        self.scalar_functions.values()
    }

    /// Get an aggregate function implementation by its function signature, such as
    /// `avg:fp64`.
    ///
    /// See <https://substrait.io/extensions/#function-signature>.
    pub fn get_aggregate_function(&self, signature: &str) -> Option<&AggregateFunctionVariant> {
        self.aggregate_functions.get(signature)
    }

    /// Get an iterator over the implementations of the aggregate function with the given name.
    pub fn aggregate_function_overloads<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a AggregateFunctionVariant> {
        self.aggregate_functions
            .values()
            .filter(move |aggregate_function| aggregate_function.name == name)
    }

    /// Get an iterator over all aggregate function implementations
    pub fn aggregate_functions(&self) -> impl Iterator<Item = &AggregateFunctionVariant> {
        self.aggregate_functions.values()
    }

    /// Add a window function implementation. Its signature must be unique.
    pub(super) fn add_window_function(
        &mut self,
        window_function: WindowFunctionVariant,
    ) -> Result<(), SimpleExtensionsError> {
        use std::collections::hash_map::Entry;
        match self.window_functions.entry(window_function.signature()) {
            Entry::Vacant(entry) => {
                entry.insert(window_function);
                Ok(())
            }
            Entry::Occupied(entry) => Err(SimpleExtensionsError::DuplicateFunctionSignature {
                signature: entry.key().clone(),
            }),
        }
    }

    /// Get a window function implementation by signature, such as `ntile:i64` or `rank:`.
    ///
    /// See <https://substrait.io/extensions/#function-signature>.
    pub fn get_window_function(&self, signature: &str) -> Option<&WindowFunctionVariant> {
        self.window_functions.get(signature)
    }

    /// Get an iterator over the implementations of the window function with the given name.
    pub fn window_function_overloads<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a WindowFunctionVariant> {
        self.window_functions
            .values()
            .filter(move |function| function.name == name)
    }

    /// Get an iterator over all window function implementations.
    pub fn window_functions(&self) -> impl Iterator<Item = &WindowFunctionVariant> {
        self.window_functions.values()
    }
}

/// resolved or unresolved.
#[derive(Debug, Default)]
pub(crate) struct TypeContext {
    /// Types that have been seen so far, now resolved.
    known: HashSet<String>,
    /// Types that have been linked to, not yet resolved.
    linked: HashSet<String>,
}

impl TypeContext {
    /// Mark a type as found
    pub fn found(&mut self, name: &str) {
        self.linked.remove(name);
        self.known.insert(name.to_string());
    }

    /// Mark a type as linked to - some other type or function references it,
    /// but we haven't seen it.
    pub fn linked(&mut self, name: &str) {
        if !self.known.contains(name) {
            self.linked.insert(name.to_string());
        }
    }
}

impl Context for TypeContext {}

// Implement parsing for the raw text representation to produce an `ExtensionFile`.
impl Parse<TypeContext> for RawExtensions {
    // A local type (rather than a `(Urn, SimpleExtensions)` tuple) so the
    // `Parsed: Into<Self>` round-trip bound can be satisfied without an
    // orphan-rule violation on the foreign `RawExtensions`.
    type Parsed = ExtensionFile;
    type Error = super::SimpleExtensionsError;

    fn parse(self, ctx: &mut TypeContext) -> Result<Self::Parsed, Self::Error> {
        let RawExtensions {
            urn,
            types,
            scalar_functions,
            aggregate_functions,
            window_functions,
            ..
        } = self;
        let urn = Urn::from_str(&urn)?;
        let mut extension = SimpleExtensions::default();

        for type_item in types {
            let custom_type = Parse::parse(type_item, ctx)?;
            extension.add_type(&custom_type)?;
        }

        for scalar_fn in scalar_functions {
            match ScalarFunctionVariant::from_raw(scalar_fn, ctx) {
                Ok(implementations) => {
                    for implementation in implementations {
                        extension.add_scalar_function(implementation)?;
                    }
                }
                Err(ScalarFunctionError::NotYetImplemented(_)) => {
                    // Skip functions with unimplemented features (e.g., type derivations)
                    // These will be supported in a future update
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
        }

        for aggregate_fn in aggregate_functions {
            match AggregateFunctionVariant::from_raw(aggregate_fn, ctx) {
                Ok(implementations) => {
                    for implementation in implementations {
                        extension.add_aggregate_function(implementation)?;
                    }
                }
                Err(AggregateFunctionError::FunctionError(
                    ScalarFunctionError::NotYetImplemented(_),
                )) => continue,
                Err(e) => return Err(e.into()),
            }
        }

        for window_fn in window_functions {
            match WindowFunctionVariant::from_raw(window_fn, ctx) {
                Ok(implementations) => {
                    for implementation in implementations {
                        extension.add_window_function(implementation)?;
                    }
                }
                Err(WindowFunctionError::FunctionError(AggregateFunctionError::FunctionError(
                    ScalarFunctionError::NotYetImplemented(_),
                ))) => continue,
                Err(e) => return Err(e.into()),
            }
        }

        if let Some(missing) = ctx.linked.iter().next() {
            // TODO: Track originating type(s) to improve this error message.
            return Err(super::SimpleExtensionsError::UnresolvedTypeReference {
                type_name: missing.clone(),
            });
        }

        Ok(ExtensionFile { urn, extension })
    }
}

/// Build the raw text representation ([`RawExtensions`]) from a canonical
/// [`Urn`] and parsed [`SimpleExtensions`].
///
/// This is a free function rather than a `From` impl because [`RawExtensions`]
/// is defined in the `substrait-extensions` crate, so the orphan rule forbids
/// implementing `From` for it here.
pub(super) fn to_raw_extensions(urn: Urn, extension: SimpleExtensions) -> RawExtensions {
    let types = extension
        .into_types()
        .into_values()
        .map(Into::into)
        .collect();

    RawExtensions {
        urn: urn.to_string(),
        aggregate_functions: vec![],
        dependencies: IndexMap::new(),
        description: None,
        metadata: Default::default(),
        scalar_functions: vec![],
        table_functions: vec![],
        type_variations: vec![],
        types,
        window_functions: vec![],
    }
}
