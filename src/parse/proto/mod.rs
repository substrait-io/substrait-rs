// SPDX-License-Identifier: Apache-2.0

//! Parsing of [proto](crate::proto) types.

mod version;
use std::collections::{HashMap, hash_map::Entry};

use thiserror::Error;

pub use version::{Version, VersionError};

mod plan_version;
pub use plan_version::{PlanVersion, PlanVersionError};

mod plan;
pub use plan::{Plan, PlanError};

use crate::{
    parse::{
        Anchor,
        context::ContextError,
        proto::extensions::{
            ExtensionFunction, ExtensionType, ExtensionTypeVariation, SimpleExtensionUrn,
        },
        text::simple_extensions::{CustomType, Registry, ScalarFunctionVariant},
    },
    urn::Urn,
};

pub mod extensions;

/// The simple extensions of a Substrait plan, linked to the [Registry] that
/// defines them.
///
/// This tracks the plan's simple extension URNs and declarations by anchor.
pub struct PlanExtensions<'r> {
    /// The registry that defines the extensions this plan refers to.
    registry: &'r Registry,
    simple_extensions: HashMap<Anchor<SimpleExtensionUrn>, Urn>,
    types: HashMap<Anchor<ExtensionType>, ExtensionType>,
    type_variations: HashMap<Anchor<ExtensionTypeVariation>, ExtensionTypeVariation>,
    functions: HashMap<Anchor<ExtensionFunction>, ExtensionFunction>,
}

impl super::Context for PlanExtensions<'_> {}

impl<'r> PlanExtensions<'r> {
    /// Create empty plan extensions that resolve against `registry`.
    pub(crate) fn new(registry: &'r Registry) -> Self {
        Self {
            registry,
            simple_extensions: HashMap::new(),
            types: HashMap::new(),
            type_variations: HashMap::new(),
            functions: HashMap::new(),
        }
    }

    /// Returns the registry that defines the extensions this plan refers to.
    pub fn registry(&self) -> &'r Registry {
        self.registry
    }

    /// Register a [SimpleExtensionUrn] with this registry, rejecting duplicate
    /// anchors.
    pub fn add_simple_extension_urn(
        &mut self,
        simple_extension_urn: &SimpleExtensionUrn,
    ) -> Result<(), ContextError> {
        let anchor = simple_extension_urn.anchor();
        match self.simple_extensions.entry(anchor) {
            Entry::Occupied(_) => Err(ContextError::DuplicateSimpleExtension(anchor)),
            Entry::Vacant(entry) => {
                entry.insert(simple_extension_urn.urn().clone());
                Ok(())
            }
        }
    }

    /// Look up the [Urn] for a previously registered anchor. Returns an error
    /// if the anchor has not been seen.
    pub fn get_simple_extension_urn(&self, anchor: &Anchor<SimpleExtensionUrn>) -> Option<&Urn> {
        self.simple_extensions.get(anchor)
    }

    /// Register an [ExtensionType] declaration, rejecting undefined simple
    /// extensions and duplicate anchors.
    pub(crate) fn add_extension_type(
        &mut self,
        extension_type: &ExtensionType,
    ) -> Result<(), ContextError> {
        self.check_simple_extension(extension_type.extension_urn())?;
        insert_unique(
            &mut self.types,
            extension_type.anchor(),
            extension_type,
            ContextError::DuplicateExtensionType,
        )
    }

    /// Register an [ExtensionTypeVariation] declaration, rejecting undefined
    /// simple extensions and duplicate anchors.
    pub(crate) fn add_extension_type_variation(
        &mut self,
        type_variation: &ExtensionTypeVariation,
    ) -> Result<(), ContextError> {
        self.check_simple_extension(type_variation.extension_urn())?;
        insert_unique(
            &mut self.type_variations,
            type_variation.anchor(),
            type_variation,
            ContextError::DuplicateExtensionTypeVariation,
        )
    }

    /// Register an [ExtensionFunction] declaration, rejecting undefined simple
    /// extensions and duplicate anchors.
    pub(crate) fn add_extension_function(
        &mut self,
        function: &ExtensionFunction,
    ) -> Result<(), ContextError> {
        self.check_simple_extension(function.extension_urn())?;
        insert_unique(
            &mut self.functions,
            function.anchor(),
            function,
            ContextError::DuplicateExtensionFunction,
        )
    }

    /// Look up a declared [ExtensionType] by anchor.
    pub fn get_extension_type(&self, anchor: &Anchor<ExtensionType>) -> Option<&ExtensionType> {
        self.types.get(anchor)
    }

    /// Look up a declared [ExtensionTypeVariation] by anchor.
    pub fn get_extension_type_variation(
        &self,
        anchor: &Anchor<ExtensionTypeVariation>,
    ) -> Option<&ExtensionTypeVariation> {
        self.type_variations.get(anchor)
    }

    /// Look up a declared [ExtensionFunction] by anchor.
    pub fn get_extension_function(
        &self,
        anchor: &Anchor<ExtensionFunction>,
    ) -> Option<&ExtensionFunction> {
        self.functions.get(anchor)
    }

    /// Resolve a function reference from the plan, such as the
    /// `function_reference` of a scalar function expression, to its definition
    /// in the registry.
    pub fn scalar_function(
        &self,
        function_reference: u32,
    ) -> Result<&'r ScalarFunctionVariant, PlanExtensionsError> {
        let function = self
            .get_extension_function(&Anchor::new(function_reference))
            .ok_or(PlanExtensionsError::UndeclaredFunction(function_reference))?;
        let urn = self.declared_urn(function.extension_urn());
        self.registry
            .get_scalar_function(urn, function.name())
            .ok_or_else(|| PlanExtensionsError::UnknownScalarFunction {
                urn: urn.clone(),
                signature: function.name().to_string(),
            })
    }

    /// Resolve a type reference from the plan, such as the `type_reference`
    /// of a user-defined type, to its definition in the registry.
    pub fn custom_type(&self, type_reference: u32) -> Result<&'r CustomType, PlanExtensionsError> {
        let extension_type = self
            .get_extension_type(&Anchor::new(type_reference))
            .ok_or(PlanExtensionsError::UndeclaredType(type_reference))?;
        let urn = self.declared_urn(extension_type.extension_urn());
        self.registry
            .get_type(urn, extension_type.name())
            .ok_or_else(|| PlanExtensionsError::UnknownType {
                urn: urn.clone(),
                name: extension_type.name().to_string(),
            })
    }

    /// The URN of a simple extension that a declaration refers to.
    fn declared_urn(&self, anchor: Anchor<SimpleExtensionUrn>) -> &Urn {
        self.simple_extensions
            .get(&anchor)
            .expect("declarations are only registered for defined simple extensions")
    }

    fn check_simple_extension(
        &self,
        anchor: Anchor<SimpleExtensionUrn>,
    ) -> Result<(), ContextError> {
        if self.simple_extensions.contains_key(&anchor) {
            Ok(())
        } else {
            Err(ContextError::UndefinedSimpleExtension(anchor))
        }
    }
}

/// Errors when resolving a plan's extension references.
#[derive(Debug, Error, PartialEq)]
pub enum PlanExtensionsError {
    /// The plan does not declare a function with this anchor.
    #[error("no extension function is declared with anchor `{0}`")]
    UndeclaredFunction(u32),

    /// The plan does not declare a type with this anchor.
    #[error("no extension type is declared with anchor `{0}`")]
    UndeclaredType(u32),

    /// The registry has no scalar function with the declared signature.
    #[error("scalar function `{signature}` not found in `{urn}`")]
    UnknownScalarFunction {
        /// The URN of the declared simple extension.
        urn: Urn,
        /// The declared function signature, such as `add:i32_i32`.
        signature: String,
    },

    /// The registry has no type with the declared name.
    #[error("type `{name}` not found in `{urn}`")]
    UnknownType {
        /// The URN of the declared simple extension.
        urn: Urn,
        /// The declared type name.
        name: String,
    },
}

/// Insert a declaration under its anchor, rejecting an anchor that is already used.
fn insert_unique<T: Clone>(
    declarations: &mut HashMap<Anchor<T>, T>,
    anchor: Anchor<T>,
    declaration: &T,
    duplicate: impl FnOnce(Anchor<T>) -> ContextError,
) -> Result<(), ContextError> {
    match declarations.entry(anchor) {
        Entry::Occupied(_) => Err(duplicate(anchor)),
        Entry::Vacant(entry) => {
            entry.insert(declaration.clone());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        parse::{Context as _, text::simple_extensions::ExtensionFile},
        proto::{self, extensions::simple_extension_declaration as declaration},
    };
    use std::str::FromStr;

    const URN: &str = "extension:example.com:geometry";

    fn registry() -> Registry {
        let file = ExtensionFile::read_from_str(format!(
            r#"urn: {URN}
types:
  - name: point
scalar_functions:
  - name: distance
    impls:
      - args:
          - value: u!point
          - value: u!point
        return: fp64
"#
        ))
        .unwrap();
        Registry::new([file]).unwrap()
    }

    fn plan_extensions(
        registry: &Registry,
        declarations: Vec<declaration::MappingType>,
    ) -> PlanExtensions<'_> {
        let mut extensions = PlanExtensions::new(registry);
        extensions
            .parse(proto::extensions::SimpleExtensionUrn {
                extension_urn_anchor: 1,
                urn: URN.to_string(),
            })
            .unwrap();
        for mapping_type in declarations {
            extensions
                .parse(proto::extensions::SimpleExtensionDeclaration {
                    mapping_type: Some(mapping_type),
                })
                .unwrap();
        }
        extensions
    }

    fn function(function_anchor: u32, name: &str) -> declaration::MappingType {
        declaration::MappingType::ExtensionFunction(declaration::ExtensionFunction {
            extension_urn_reference: 1,
            function_anchor,
            name: name.to_string(),
        })
    }

    fn extension_type(type_anchor: u32, name: &str) -> declaration::MappingType {
        declaration::MappingType::ExtensionType(declaration::ExtensionType {
            extension_urn_reference: 1,
            type_anchor,
            name: name.to_string(),
        })
    }

    #[test]
    fn resolves_declared_scalar_functions() {
        let registry = registry();
        let extensions = plan_extensions(
            &registry,
            vec![
                function(7, "distance:u!point_u!point"),
                function(8, "distance:fp64_fp64"),
            ],
        );

        let distance = extensions.scalar_function(7).unwrap();
        assert_eq!(distance.signature(), "distance:u!point_u!point");
        assert_eq!(
            extensions.scalar_function(8),
            Err(PlanExtensionsError::UnknownScalarFunction {
                urn: Urn::from_str(URN).unwrap(),
                signature: "distance:fp64_fp64".to_string(),
            })
        );
        assert_eq!(
            extensions.scalar_function(9),
            Err(PlanExtensionsError::UndeclaredFunction(9))
        );
    }

    #[test]
    fn resolves_declared_types() {
        let registry = registry();
        let extensions = plan_extensions(
            &registry,
            vec![extension_type(1, "point"), extension_type(2, "line")],
        );

        assert_eq!(extensions.custom_type(1).unwrap().name, "point");
        assert_eq!(
            extensions.custom_type(2),
            Err(PlanExtensionsError::UnknownType {
                urn: Urn::from_str(URN).unwrap(),
                name: "line".to_string(),
            })
        );
        assert_eq!(
            extensions.custom_type(3),
            Err(PlanExtensionsError::UndeclaredType(3))
        );
    }
}
