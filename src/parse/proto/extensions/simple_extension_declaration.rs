// SPDX-License-Identifier: Apache-2.0

//! Parsing of [proto::extensions::SimpleExtensionDeclaration].

use thiserror::Error;

use crate::{
    parse::{
        Anchor, Parse, context::ContextError, proto::PlanExtensions,
        proto::extensions::SimpleExtensionUrn,
    },
    proto::{self, extensions::simple_extension_declaration as declaration},
};

/// A parsed [proto::extensions::SimpleExtensionDeclaration].
///
/// Each declaration binds a plan-local anchor to a name in a simple extension.
#[derive(Clone, Debug, PartialEq)]
pub enum SimpleExtensionDeclaration {
    /// A declared extension type.
    ExtensionType(ExtensionType),
    /// A declared extension type variation.
    ExtensionTypeVariation(ExtensionTypeVariation),
    /// A declared extension function.
    ExtensionFunction(ExtensionFunction),
}

/// A parsed [declaration::ExtensionType].
#[derive(Clone, Debug, PartialEq)]
pub struct ExtensionType {
    extension_urn: Anchor<SimpleExtensionUrn>,
    anchor: Anchor<Self>,
    name: String,
}

impl ExtensionType {
    /// Returns the anchor of the simple extension that defines this type.
    ///
    /// See [declaration::ExtensionType::extension_urn_reference].
    pub fn extension_urn(&self) -> Anchor<SimpleExtensionUrn> {
        self.extension_urn
    }

    /// Returns the plan-local anchor of this type.
    ///
    /// See [declaration::ExtensionType::type_anchor].
    pub fn anchor(&self) -> Anchor<Self> {
        self.anchor
    }

    /// Returns the name of this type in its simple extension.
    ///
    /// See [declaration::ExtensionType::name].
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// A parsed [declaration::ExtensionTypeVariation].
#[derive(Clone, Debug, PartialEq)]
pub struct ExtensionTypeVariation {
    extension_urn: Anchor<SimpleExtensionUrn>,
    anchor: Anchor<Self>,
    name: String,
}

impl ExtensionTypeVariation {
    /// Returns the anchor of the simple extension that defines this type variation.
    ///
    /// See [declaration::ExtensionTypeVariation::extension_urn_reference].
    pub fn extension_urn(&self) -> Anchor<SimpleExtensionUrn> {
        self.extension_urn
    }

    /// Returns the plan-local anchor of this type variation.
    ///
    /// See [declaration::ExtensionTypeVariation::type_variation_anchor].
    pub fn anchor(&self) -> Anchor<Self> {
        self.anchor
    }

    /// Returns the name of this type variation in its simple extension.
    ///
    /// See [declaration::ExtensionTypeVariation::name].
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// A parsed [declaration::ExtensionFunction].
#[derive(Clone, Debug, PartialEq)]
pub struct ExtensionFunction {
    extension_urn: Anchor<SimpleExtensionUrn>,
    anchor: Anchor<Self>,
    name: String,
}

impl ExtensionFunction {
    /// Returns the anchor of the simple extension that defines this function.
    ///
    /// See [declaration::ExtensionFunction::extension_urn_reference].
    pub fn extension_urn(&self) -> Anchor<SimpleExtensionUrn> {
        self.extension_urn
    }

    /// Returns the plan-local anchor of this function.
    ///
    /// See [declaration::ExtensionFunction::function_anchor].
    pub fn anchor(&self) -> Anchor<Self> {
        self.anchor
    }

    /// Returns the function signature, such as `add:i32_i32`.
    ///
    /// See [declaration::ExtensionFunction::name].
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Parse errors for [proto::extensions::SimpleExtensionDeclaration].
#[derive(Debug, Error, PartialEq)]
pub enum SimpleExtensionDeclarationError {
    /// The declaration has no mapping type.
    #[error("simple extension declaration must have a mapping type")]
    MissingMappingType,

    /// Context error
    #[error(transparent)]
    Context(#[from] ContextError),
}

impl Parse<PlanExtensions<'_>> for proto::extensions::SimpleExtensionDeclaration {
    type Parsed = SimpleExtensionDeclaration;
    type Error = SimpleExtensionDeclarationError;

    fn parse(self, ctx: &mut PlanExtensions<'_>) -> Result<Self::Parsed, Self::Error> {
        let declaration = match self.mapping_type {
            None => return Err(SimpleExtensionDeclarationError::MissingMappingType),
            Some(declaration::MappingType::ExtensionType(extension_type)) => {
                let extension_type = ExtensionType {
                    extension_urn: Anchor::new(extension_type.extension_urn_reference),
                    anchor: Anchor::new(extension_type.type_anchor),
                    name: extension_type.name,
                };
                ctx.add_extension_type(&extension_type)?;
                SimpleExtensionDeclaration::ExtensionType(extension_type)
            }
            Some(declaration::MappingType::ExtensionTypeVariation(type_variation)) => {
                let type_variation = ExtensionTypeVariation {
                    extension_urn: Anchor::new(type_variation.extension_urn_reference),
                    anchor: Anchor::new(type_variation.type_variation_anchor),
                    name: type_variation.name,
                };
                ctx.add_extension_type_variation(&type_variation)?;
                SimpleExtensionDeclaration::ExtensionTypeVariation(type_variation)
            }
            Some(declaration::MappingType::ExtensionFunction(function)) => {
                let function = ExtensionFunction {
                    extension_urn: Anchor::new(function.extension_urn_reference),
                    anchor: Anchor::new(function.function_anchor),
                    name: function.name,
                };
                ctx.add_extension_function(&function)?;
                SimpleExtensionDeclaration::ExtensionFunction(function)
            }
        };
        Ok(declaration)
    }
}

impl From<SimpleExtensionDeclaration> for proto::extensions::SimpleExtensionDeclaration {
    fn from(declaration: SimpleExtensionDeclaration) -> Self {
        let mapping_type = match declaration {
            SimpleExtensionDeclaration::ExtensionType(extension_type) => {
                declaration::MappingType::ExtensionType(declaration::ExtensionType {
                    extension_urn_reference: extension_type.extension_urn.into_inner(),
                    type_anchor: extension_type.anchor.into_inner(),
                    name: extension_type.name,
                })
            }
            SimpleExtensionDeclaration::ExtensionTypeVariation(type_variation) => {
                declaration::MappingType::ExtensionTypeVariation(
                    declaration::ExtensionTypeVariation {
                        extension_urn_reference: type_variation.extension_urn.into_inner(),
                        type_variation_anchor: type_variation.anchor.into_inner(),
                        name: type_variation.name,
                    },
                )
            }
            SimpleExtensionDeclaration::ExtensionFunction(function) => {
                declaration::MappingType::ExtensionFunction(declaration::ExtensionFunction {
                    extension_urn_reference: function.extension_urn.into_inner(),
                    function_anchor: function.anchor.into_inner(),
                    name: function.name,
                })
            }
        };
        proto::extensions::SimpleExtensionDeclaration {
            mapping_type: Some(mapping_type),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{Context as _, text::simple_extensions::Registry};

    fn with_urn(registry: &Registry) -> PlanExtensions<'_> {
        let mut ctx = PlanExtensions::new(registry);
        ctx.parse(proto::extensions::SimpleExtensionUrn {
            extension_urn_anchor: 1,
            urn: "extension:substrait-rs:test".to_string(),
        })
        .unwrap();
        ctx
    }

    fn function(
        extension_urn_reference: u32,
        function_anchor: u32,
    ) -> proto::extensions::SimpleExtensionDeclaration {
        proto::extensions::SimpleExtensionDeclaration {
            mapping_type: Some(declaration::MappingType::ExtensionFunction(
                declaration::ExtensionFunction {
                    extension_urn_reference,
                    function_anchor,
                    name: "add:i32_i32".to_string(),
                },
            )),
        }
    }

    #[test]
    fn parse_and_round_trip_each_mapping_type() {
        let registry = Registry::new([]).unwrap();
        let mut ctx = with_urn(&registry);
        let declarations = [
            declaration::MappingType::ExtensionType(declaration::ExtensionType {
                extension_urn_reference: 1,
                type_anchor: 2,
                name: "point".to_string(),
            }),
            declaration::MappingType::ExtensionTypeVariation(declaration::ExtensionTypeVariation {
                extension_urn_reference: 1,
                type_variation_anchor: 3,
                name: "dictionary".to_string(),
            }),
            declaration::MappingType::ExtensionFunction(declaration::ExtensionFunction {
                extension_urn_reference: 1,
                function_anchor: 4,
                name: "add:i32_i32".to_string(),
            }),
        ];
        for mapping_type in declarations {
            let raw = proto::extensions::SimpleExtensionDeclaration {
                mapping_type: Some(mapping_type),
            };
            let parsed = ctx.parse(raw.clone()).unwrap();
            assert_eq!(
                proto::extensions::SimpleExtensionDeclaration::from(parsed),
                raw
            );
        }

        let point = ctx.get_extension_type(&Anchor::new(2)).unwrap();
        assert_eq!(
            (point.extension_urn(), point.name()),
            (Anchor::new(1), "point")
        );
        let dictionary = ctx.get_extension_type_variation(&Anchor::new(3)).unwrap();
        assert_eq!(dictionary.name(), "dictionary");
        let add = ctx.get_extension_function(&Anchor::new(4)).unwrap();
        assert_eq!(add.name(), "add:i32_i32");
    }

    #[test]
    fn missing_mapping_type() {
        let registry = Registry::new([]).unwrap();
        assert_eq!(
            with_urn(&registry).parse(proto::extensions::SimpleExtensionDeclaration::default()),
            Err(SimpleExtensionDeclarationError::MissingMappingType)
        );
    }

    #[test]
    fn undefined_simple_extension() {
        let registry = Registry::new([]).unwrap();
        assert_eq!(
            with_urn(&registry).parse(function(2, 1)),
            Err(SimpleExtensionDeclarationError::Context(
                ContextError::UndefinedSimpleExtension(Anchor::new(2))
            ))
        );
    }

    #[test]
    fn duplicate_anchor() {
        let registry = Registry::new([]).unwrap();
        let mut ctx = with_urn(&registry);
        assert!(ctx.parse(function(1, 7)).is_ok());
        assert_eq!(
            ctx.parse(function(1, 7)),
            Err(SimpleExtensionDeclarationError::Context(
                ContextError::DuplicateExtensionFunction(Anchor::new(7))
            ))
        );
    }

    #[test]
    fn anchors_are_scoped_by_mapping_type() {
        let registry = Registry::new([]).unwrap();
        let mut ctx = with_urn(&registry);
        assert!(ctx.parse(function(1, 1)).is_ok());
        let extension_type = proto::extensions::SimpleExtensionDeclaration {
            mapping_type: Some(declaration::MappingType::ExtensionType(
                declaration::ExtensionType {
                    extension_urn_reference: 1,
                    type_anchor: 1,
                    name: "point".to_string(),
                },
            )),
        };
        assert!(ctx.parse(extension_type).is_ok());
    }
}
