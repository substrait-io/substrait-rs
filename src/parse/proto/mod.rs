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
        Anchor, Context as _,
        context::ContextError,
        proto::extensions::SimpleExtensionUrn,
        text::simple_extensions::{CustomType, Registry, ScalarFunctionVariant},
    },
    proto::extensions::{
        SimpleExtensionDeclaration,
        simple_extension_declaration::{ExtensionFunction, ExtensionType, MappingType},
    },
    urn::Urn,
};

pub mod extensions;

/// The simple extensions of a Substrait plan, linked to the [Registry] that
/// defines them.
///
/// This tracks the plan's simple extension URNs, types, and functions by anchor.
/// Type-variation declarations are unsupported and return an error.
pub struct PlanExtensions<'r> {
    /// The registry that defines the extensions this plan refers to.
    registry: &'r Registry,
    simple_extensions: HashMap<Anchor<SimpleExtensionUrn>, Urn>,
    functions: HashMap<Anchor<ExtensionFunction>, Declaration>,
    types: HashMap<Anchor<ExtensionType>, Declaration>,
}

/// An extension declaration identified by its URN anchor and name.
struct Declaration {
    urn_anchor: Anchor<SimpleExtensionUrn>,
    name: String,
}

impl super::Context for PlanExtensions<'_> {}

impl<'r> PlanExtensions<'r> {
    /// Parse all extension URNs and declarations for a plan.
    ///
    /// URNs are registered before declarations are checked. Registry definitions
    /// are resolved only when looked up.
    pub(crate) fn parse(
        registry: &'r Registry,
        extension_urns: impl IntoIterator<Item = crate::proto::extensions::SimpleExtensionUrn>,
        declarations: impl IntoIterator<Item = SimpleExtensionDeclaration>,
    ) -> Result<Self, PlanError> {
        let mut extensions = Self {
            registry,
            simple_extensions: HashMap::new(),
            functions: HashMap::new(),
            types: HashMap::new(),
        };
        for urn in extension_urns {
            extensions.parse(urn)?;
        }
        for declaration in declarations {
            extensions.add_declaration(declaration)?;
        }
        Ok(extensions)
    }

    /// Register a [SimpleExtensionUrn] with these plan extensions, rejecting
    /// duplicate anchors.
    fn add_simple_extension_urn(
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

    /// Record a type or function declaration, rejecting a missing mapping type,
    /// an undefined simple extension, or a duplicate anchor within its kind.
    /// Type-variation declarations return an unsupported-feature error.
    fn add_declaration(
        &mut self,
        declaration: SimpleExtensionDeclaration,
    ) -> Result<(), DeclarationError> {
        match declaration.mapping_type {
            None => Err(DeclarationError::MissingMappingType),
            Some(MappingType::ExtensionFunction(declared)) => {
                let urn_anchor = Anchor::new(declared.extension_urn_reference);
                if !self.simple_extensions.contains_key(&urn_anchor) {
                    return Err(DeclarationError::UndefinedSimpleExtension(urn_anchor));
                }
                let function_anchor = Anchor::new(declared.function_anchor);
                match self.functions.entry(function_anchor) {
                    Entry::Occupied(_) => Err(DeclarationError::DuplicateAnchor(function_anchor)),
                    Entry::Vacant(entry) => {
                        entry.insert(Declaration {
                            urn_anchor,
                            name: declared.name,
                        });
                        Ok(())
                    }
                }
            }
            Some(MappingType::ExtensionType(declared)) => {
                let urn_anchor = Anchor::new(declared.extension_urn_reference);
                if !self.simple_extensions.contains_key(&urn_anchor) {
                    return Err(DeclarationError::UndefinedSimpleExtension(urn_anchor));
                }
                let type_anchor = Anchor::new(declared.type_anchor);
                match self.types.entry(type_anchor) {
                    Entry::Occupied(_) => Err(DeclarationError::DuplicateTypeAnchor(type_anchor)),
                    Entry::Vacant(entry) => {
                        entry.insert(Declaration {
                            urn_anchor,
                            name: declared.name,
                        });
                        Ok(())
                    }
                }
            }
            Some(MappingType::ExtensionTypeVariation(_)) => {
                Err(DeclarationError::UnsupportedTypeVariation)
            }
        }
    }

    /// Resolve a plan's user-defined type reference to its registry definition.
    ///
    /// Like function lookup, this checks the registry when called rather than
    /// while parsing the plan. Type and function anchors have separate namespaces.
    pub fn get_type(&self, type_reference: u32) -> Result<&'r CustomType, PlanExtensionsError> {
        let type_anchor = Anchor::new(type_reference);
        let Declaration { urn_anchor, name } = self
            .types
            .get(&type_anchor)
            .ok_or(PlanExtensionsError::UndeclaredType(type_anchor))?;
        let urn = &self.simple_extensions[urn_anchor];
        self.registry
            .get_type(urn, name)
            .ok_or_else(|| PlanExtensionsError::UnknownType {
                urn: urn.clone(),
                name: name.clone(),
            })
    }

    /// Resolve a function reference from the plan, such as the
    /// `function_reference` of a scalar function expression, to its definition
    /// in the registry.
    ///
    /// Function anchors are shared by all kinds of functions. This lookup searches
    /// only scalar functions and returns [PlanExtensionsError::UnknownScalarFunction]
    /// if the declared signature has no matching scalar definition.
    pub fn scalar_function(
        &self,
        function_reference: u32,
    ) -> Result<&'r ScalarFunctionVariant, PlanExtensionsError> {
        let function_anchor = Anchor::new(function_reference);
        let Declaration { urn_anchor, name } = self
            .functions
            .get(&function_anchor)
            .ok_or(PlanExtensionsError::UndeclaredFunction(function_anchor))?;
        let urn = &self.simple_extensions[urn_anchor];
        self.registry.get_scalar_function(urn, name).ok_or_else(|| {
            PlanExtensionsError::UnknownScalarFunction {
                urn: urn.clone(),
                signature: name.clone(),
            }
        })
    }
}

/// Errors when recording a plan's simple extension declarations.
#[non_exhaustive]
#[derive(Debug, Error, PartialEq)]
pub enum DeclarationError {
    /// The declaration has no mapping type.
    #[error("simple extension declaration must have a mapping type")]
    MissingMappingType,

    /// Type-variation declarations are not yet supported.
    #[error("type-variation declarations are not yet supported")]
    UnsupportedTypeVariation,

    /// The declaration refers to a simple extension the plan does not define.
    #[error("undefined reference to simple extension with anchor `{0}`")]
    UndefinedSimpleExtension(Anchor<SimpleExtensionUrn>),

    /// Another function declaration already uses this anchor.
    #[error("duplicate anchor `{0}` for extension function")]
    DuplicateAnchor(Anchor<ExtensionFunction>),

    /// Another type declaration already uses this anchor.
    #[error("duplicate anchor `{0}` for extension type")]
    DuplicateTypeAnchor(Anchor<ExtensionType>),
}

/// Errors when resolving a plan's extension references.
#[non_exhaustive]
#[derive(Debug, Error, PartialEq)]
pub enum PlanExtensionsError {
    /// The plan does not declare a type with this anchor.
    #[error("no extension type is declared with anchor `{0}`")]
    UndeclaredType(Anchor<ExtensionType>),

    /// The registry has no type with the declared name.
    #[error("type `{name}` not found in `{urn}`")]
    UnknownType {
        /// The URN of the declared simple extension.
        urn: Urn,
        /// The declared type name.
        name: String,
    },

    /// The plan does not declare a function with this anchor.
    #[error("no extension function is declared with anchor `{0}`")]
    UndeclaredFunction(Anchor<ExtensionFunction>),

    /// The registry has no scalar function with the declared signature.
    #[error("scalar function `{signature}` not found in `{urn}`")]
    UnknownScalarFunction {
        /// The URN of the declared simple extension.
        urn: Urn,
        /// The declared function signature, such as `add:i32_i32`.
        signature: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        parse::text::simple_extensions::ExtensionFile,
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

    fn with_urn(registry: &Registry) -> PlanExtensions<'_> {
        PlanExtensions::parse(
            registry,
            [proto::extensions::SimpleExtensionUrn {
                extension_urn_anchor: 1,
                urn: URN.to_string(),
            }],
            [],
        )
        .unwrap()
    }

    fn declare(mapping_type: MappingType) -> proto::extensions::SimpleExtensionDeclaration {
        proto::extensions::SimpleExtensionDeclaration {
            mapping_type: Some(mapping_type),
        }
    }

    fn function(extension_urn_reference: u32, function_anchor: u32, name: &str) -> MappingType {
        MappingType::ExtensionFunction(declaration::ExtensionFunction {
            extension_urn_reference,
            function_anchor,
            name: name.to_string(),
        })
    }

    #[test]
    fn resolves_declared_scalar_functions() {
        let registry = registry();
        let mut extensions = with_urn(&registry);
        for mapping_type in [
            function(1, 7, "distance:u!point_u!point"),
            function(1, 8, "distance:fp64_fp64"),
        ] {
            extensions.add_declaration(declare(mapping_type)).unwrap();
        }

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
            Err(PlanExtensionsError::UndeclaredFunction(Anchor::new(9)))
        );
    }

    fn type_declaration(urn_reference: u32, anchor: u32, name: &str) -> MappingType {
        MappingType::ExtensionType(declaration::ExtensionType {
            extension_urn_reference: urn_reference,
            type_anchor: anchor,
            name: name.to_string(),
        })
    }

    #[test]
    fn resolves_type_and_function_with_the_same_anchor() {
        let registry = registry();
        let mut extensions = with_urn(&registry);
        extensions
            .add_declaration(declare(type_declaration(1, 0, "point")))
            .unwrap();
        extensions
            .add_declaration(declare(function(1, 0, "distance:u!point_u!point")))
            .unwrap();

        let point = extensions.get_type(0).unwrap();
        assert!(std::ptr::eq(
            point,
            registry
                .get_type(&Urn::from_str(URN).unwrap(), "point")
                .unwrap()
        ));
        assert_eq!(extensions.scalar_function(0).unwrap().name, "distance");
    }

    #[test]
    fn type_lookup_is_lazy() {
        for registry in [registry(), Registry::new([]).unwrap()] {
            let mut extensions = with_urn(&registry);
            extensions
                .add_declaration(declare(type_declaration(1, 7, "missing")))
                .unwrap();

            assert_eq!(
                extensions.get_type(7),
                Err(PlanExtensionsError::UnknownType {
                    urn: Urn::from_str(URN).unwrap(),
                    name: "missing".to_string(),
                })
            );
            assert_eq!(
                extensions.get_type(8),
                Err(PlanExtensionsError::UndeclaredType(Anchor::new(8)))
            );
        }
    }

    #[test]
    fn invalid_type_declarations() {
        let registry = registry();
        let mut extensions = with_urn(&registry);
        assert_eq!(
            extensions.add_declaration(declare(type_declaration(2, 7, "point"))),
            Err(DeclarationError::UndefinedSimpleExtension(Anchor::new(2)))
        );
        extensions
            .add_declaration(declare(type_declaration(1, 7, "point")))
            .unwrap();
        assert_eq!(
            extensions.add_declaration(declare(type_declaration(1, 7, "other"))),
            Err(DeclarationError::DuplicateTypeAnchor(Anchor::new(7)))
        );
    }

    #[test]
    fn declarations_reference_one_stored_urn() {
        let registry = Registry::new([]).unwrap();
        let urn = format!("extension:example.com:{}", "x".repeat(4096));
        let mut extensions = PlanExtensions::parse(
            &registry,
            [proto::extensions::SimpleExtensionUrn {
                extension_urn_anchor: 1,
                urn: urn.clone(),
            }],
            [],
        )
        .unwrap();

        for anchor in 0..128 {
            extensions
                .add_declaration(declare(function(1, anchor, "unknown:i32")))
                .unwrap();
            extensions
                .add_declaration(declare(type_declaration(1, anchor, "unknown")))
                .unwrap();
        }

        assert_eq!(extensions.simple_extensions.len(), 1);
        assert_eq!(extensions.functions.len(), 128);
        assert_eq!(extensions.types.len(), 128);
        for declaration in extensions
            .functions
            .values()
            .chain(extensions.types.values())
        {
            assert_eq!(declaration.urn_anchor, Anchor::new(1));
        }
        assert_eq!(
            extensions.get_type(127),
            Err(PlanExtensionsError::UnknownType {
                urn: Urn::from_str(&urn).unwrap(),
                name: "unknown".to_string(),
            })
        );
        assert_eq!(
            extensions.scalar_function(127),
            Err(PlanExtensionsError::UnknownScalarFunction {
                urn: Urn::from_str(&urn).unwrap(),
                signature: "unknown:i32".to_string(),
            })
        );
    }

    #[test]
    fn invalid_declarations() {
        let registry = registry();
        let mut extensions = with_urn(&registry);
        assert_eq!(
            extensions.add_declaration(proto::extensions::SimpleExtensionDeclaration::default()),
            Err(DeclarationError::MissingMappingType)
        );
        assert_eq!(
            extensions.add_declaration(declare(function(2, 7, "add:i32_i32"))),
            Err(DeclarationError::UndefinedSimpleExtension(Anchor::new(2)))
        );
        extensions
            .add_declaration(declare(function(1, 7, "add:i32_i32")))
            .unwrap();
        assert_eq!(
            extensions.add_declaration(declare(function(1, 7, "add:i64_i64"))),
            Err(DeclarationError::DuplicateAnchor(Anchor::new(7)))
        );
    }
}
