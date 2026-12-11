// SPDX-License-Identifier: Apache-2.0

//! Parsing of [proto](crate::proto) types.

mod version;
use std::{
    collections::{HashMap, hash_map::Entry},
    fmt,
};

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
        proto::extensions::SimpleExtensionUrn,
        text::simple_extensions::{Registry, ScalarFunctionVariant},
    },
    proto::extensions::{SimpleExtensionDeclaration, simple_extension_declaration::MappingType},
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
    types: HashMap<u32, Declaration>,
    type_variations: HashMap<u32, Declaration>,
    functions: HashMap<u32, Declaration>,
}

/// What a plan declares for an anchor: a name in a simple extension.
struct Declaration {
    urn: Urn,
    name: String,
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

    /// Register a [SimpleExtensionUrn] with these plan extensions, rejecting
    /// duplicate anchors.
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

    /// Record a simple extension declaration, rejecting a missing mapping
    /// type, an undefined simple extension, or an anchor that is already
    /// declared for the same kind of extension.
    pub(crate) fn add_declaration(
        &mut self,
        declaration: SimpleExtensionDeclaration,
    ) -> Result<(), DeclarationError> {
        let (declarations, kind, urn_reference, anchor, name) = match declaration.mapping_type {
            None => return Err(DeclarationError::MissingMappingType),
            Some(MappingType::ExtensionType(declared)) => (
                &mut self.types,
                DeclarationKind::Type,
                declared.extension_urn_reference,
                declared.type_anchor,
                declared.name,
            ),
            Some(MappingType::ExtensionTypeVariation(declared)) => (
                &mut self.type_variations,
                DeclarationKind::TypeVariation,
                declared.extension_urn_reference,
                declared.type_variation_anchor,
                declared.name,
            ),
            Some(MappingType::ExtensionFunction(declared)) => (
                &mut self.functions,
                DeclarationKind::Function,
                declared.extension_urn_reference,
                declared.function_anchor,
                declared.name,
            ),
        };
        let urn_anchor = Anchor::new(urn_reference);
        let urn = self
            .simple_extensions
            .get(&urn_anchor)
            .ok_or(DeclarationError::UndefinedSimpleExtension(urn_anchor))?
            .clone();
        match declarations.entry(anchor) {
            Entry::Occupied(_) => Err(DeclarationError::DuplicateAnchor { kind, anchor }),
            Entry::Vacant(entry) => {
                entry.insert(Declaration { urn, name });
                Ok(())
            }
        }
    }

    /// Resolve a function reference from the plan, such as the
    /// `function_reference` of a scalar function expression, to its definition
    /// in the registry.
    ///
    /// Function anchors are shared by all kinds of functions. An anchor that
    /// declares an aggregate or window function is not found here.
    pub fn scalar_function(
        &self,
        function_reference: u32,
    ) -> Result<&'r ScalarFunctionVariant, PlanExtensionsError> {
        let Declaration { urn, name } = self
            .functions
            .get(&function_reference)
            .ok_or(PlanExtensionsError::UndeclaredFunction(function_reference))?;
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

    /// The declaration refers to a simple extension the plan does not define.
    #[error("undefined reference to simple extension with anchor `{0}`")]
    UndefinedSimpleExtension(Anchor<SimpleExtensionUrn>),

    /// Another declaration of the same kind already uses this anchor.
    #[error("duplicate anchor `{anchor}` for extension {kind}")]
    DuplicateAnchor {
        /// The kind of declaration.
        kind: DeclarationKind,
        /// The repeated anchor.
        anchor: u32,
    },
}

/// The kind of a simple extension declaration. Each kind has its own anchors.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclarationKind {
    /// An extension type.
    Type,
    /// An extension type variation.
    TypeVariation,
    /// An extension function.
    Function,
}

impl fmt::Display for DeclarationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::Type => "type",
            Self::TypeVariation => "type variation",
            Self::Function => "function",
        };
        f.write_str(kind)
    }
}

/// Errors when resolving a plan's extension references.
#[non_exhaustive]
#[derive(Debug, Error, PartialEq)]
pub enum PlanExtensionsError {
    /// The plan does not declare a function with this anchor.
    #[error("no extension function is declared with anchor `{0}`")]
    UndeclaredFunction(u32),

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

    fn with_urn(registry: &Registry) -> PlanExtensions<'_> {
        let mut extensions = PlanExtensions::new(registry);
        extensions
            .parse(proto::extensions::SimpleExtensionUrn {
                extension_urn_anchor: 1,
                urn: URN.to_string(),
            })
            .unwrap();
        extensions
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
            Err(PlanExtensionsError::UndeclaredFunction(9))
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
            Err(DeclarationError::DuplicateAnchor {
                kind: DeclarationKind::Function,
                anchor: 7
            })
        );

        let other_kinds = [
            MappingType::ExtensionType(declaration::ExtensionType {
                extension_urn_reference: 1,
                type_anchor: 7,
                name: "point".to_string(),
            }),
            MappingType::ExtensionTypeVariation(declaration::ExtensionTypeVariation {
                extension_urn_reference: 1,
                type_variation_anchor: 7,
                name: "dictionary".to_string(),
            }),
        ];
        for mapping_type in other_kinds {
            extensions.add_declaration(declare(mapping_type)).unwrap();
        }
    }
}
