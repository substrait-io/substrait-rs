// SPDX-License-Identifier: Apache-2.0

//! Parsing of [proto::Plan].

use thiserror::Error;

use crate::{
    parse::{
        proto::{
            DeclarationError, PlanExtensions, Version, VersionError,
            extensions::SimpleExtensionUrnError,
        },
        text::simple_extensions::Registry,
    },
    proto,
};

/// A parsed [proto::Plan], linked to the [Registry] that defines its extensions.
///
/// The version, simple extension URNs, and function declarations are parsed.
/// Type and type-variation declarations return an unsupported-feature error.
/// Relations are kept as protobuf for now, and other plan fields are not retained yet.
pub struct Plan<'r> {
    version: Version,
    extensions: PlanExtensions<'r>,
    relations: Vec<proto::PlanRel>,
}

impl<'r> Plan<'r> {
    /// Returns the Substrait version of this plan.
    ///
    /// See [proto::Plan::version].
    pub fn version(&self) -> &Version {
        &self.version
    }

    /// Returns the simple extensions this plan declares, used to resolve its
    /// function references.
    pub fn extensions(&self) -> &PlanExtensions<'r> {
        &self.extensions
    }

    /// Returns the relations of this plan.
    ///
    /// See [proto::Plan::relations].
    pub fn relations(&self) -> &[proto::PlanRel] {
        &self.relations
    }
}

/// Parse errors for [proto::Plan].
#[non_exhaustive]
#[derive(Debug, Error, PartialEq)]
pub enum PlanError {
    /// Invalid or missing version.
    #[error("invalid plan version: {0}")]
    Version(#[from] VersionError),

    /// Invalid simple extension URN.
    #[error("invalid simple extension urn: {0}")]
    SimpleExtensionUrn(#[from] SimpleExtensionUrnError),

    /// Invalid simple extension declaration.
    #[error("invalid simple extension declaration: {0}")]
    Declaration(#[from] DeclarationError),
}

impl Registry {
    /// Parse a plan whose extensions are defined in this registry.
    ///
    /// Function references are resolved when looked up through
    /// [Plan::extensions], not while parsing.
    /// Type and type-variation declarations return an unsupported-feature error.
    ///
    /// Only the version, simple extension URNs, function declarations, and
    /// protobuf relations are retained. Other plan fields are discarded,
    /// including advanced extensions, expected type URLs, parameter bindings,
    /// type aliases, execution behavior, and named lambdas.
    /// Relations are not validated or resolved.
    pub fn parse_plan(&self, plan: proto::Plan) -> Result<Plan<'_>, PlanError> {
        let proto::Plan {
            version,
            extension_urns,
            extensions,
            relations,
            ..
        } = plan;

        let version = Version::try_from(version.ok_or(VersionError::Missing)?)?;

        let plan_extensions = PlanExtensions::parse(self, extension_urns, extensions)?;

        Ok(Plan {
            version,
            extensions: plan_extensions,
            relations,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        parse::Anchor, proto::extensions::simple_extension_declaration as declaration, version,
    };

    const ARITHMETIC: &str = "extension:io.substrait:functions_arithmetic";

    fn plan(declarations: Vec<declaration::MappingType>) -> proto::Plan {
        proto::Plan {
            version: Some(version::version()),
            extension_urns: vec![proto::extensions::SimpleExtensionUrn {
                extension_urn_anchor: 1,
                urn: ARITHMETIC.to_string(),
            }],
            extensions: declarations
                .into_iter()
                .map(
                    |mapping_type| proto::extensions::SimpleExtensionDeclaration {
                        mapping_type: Some(mapping_type),
                    },
                )
                .collect(),
            relations: vec![proto::PlanRel::default()],
            ..Default::default()
        }
    }

    fn function(extension_urn_reference: u32, function_anchor: u32) -> declaration::MappingType {
        declaration::MappingType::ExtensionFunction(declaration::ExtensionFunction {
            extension_urn_reference,
            function_anchor,
            name: "add:i32_i32".to_string(),
        })
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn resolves_core_scalar_functions() {
        let registry = Registry::from_core_extensions();
        let plan = registry.parse_plan(plan(vec![function(1, 7)])).unwrap();

        assert_eq!(plan.version().version(), &version::semver());
        assert_eq!(plan.relations().len(), 1);
        let add = plan.extensions().function(7).unwrap();
        assert_eq!(add.signature(), "add:i32_i32");
    }

    #[cfg(feature = "extensions")]
    #[test]
    fn resolves_core_aggregate_functions() {
        let registry = Registry::from_core_extensions();
        let declaration =
            declaration::MappingType::ExtensionFunction(declaration::ExtensionFunction {
                extension_urn_reference: 1,
                function_anchor: 7,
                name: "avg:fp64".to_string(),
            });
        let plan = registry.parse_plan(plan(vec![declaration])).unwrap();
        assert!(matches!(
            plan.extensions().function(7),
            Ok(crate::parse::text::simple_extensions::FunctionVariant::Aggregate(_))
        ));
    }

    #[test]
    fn rejects_type_declarations() {
        let registry = Registry::new([]).unwrap();
        let declaration = declaration::MappingType::ExtensionType(declaration::ExtensionType {
            extension_urn_reference: 1,
            type_anchor: 7,
            name: "point".to_string(),
        });

        assert_eq!(
            registry.parse_plan(plan(vec![declaration])).err(),
            Some(PlanError::Declaration(DeclarationError::UnsupportedType))
        );
    }

    #[test]
    fn rejects_type_variation_declarations() {
        let registry = Registry::new([]).unwrap();
        let declaration =
            declaration::MappingType::ExtensionTypeVariation(declaration::ExtensionTypeVariation {
                extension_urn_reference: 1,
                type_variation_anchor: 7,
                name: "dictionary".to_string(),
            });

        assert_eq!(
            registry.parse_plan(plan(vec![declaration])).err(),
            Some(PlanError::Declaration(
                DeclarationError::UnsupportedTypeVariation
            ))
        );
    }

    #[test]
    fn missing_version() {
        let registry = Registry::new([]).unwrap();
        let plan = proto::Plan {
            version: None,
            ..plan(vec![])
        };
        assert_eq!(
            registry.parse_plan(plan).err(),
            Some(PlanError::Version(VersionError::Missing))
        );
    }

    #[test]
    fn rejects_duplicate_extension_urn_anchors() {
        let registry = Registry::new([]).unwrap();
        let mut raw = plan(vec![]);
        raw.extension_urns.push(raw.extension_urns[0].clone());

        assert_eq!(
            registry.parse_plan(raw).err(),
            Some(PlanError::SimpleExtensionUrn(
                SimpleExtensionUrnError::Context(
                    crate::parse::context::ContextError::DuplicateSimpleExtension(Anchor::new(1))
                )
            ))
        );
    }

    #[test]
    fn rejects_duplicate_function_anchors() {
        let registry = Registry::new([]).unwrap();

        assert_eq!(
            registry
                .parse_plan(plan(vec![function(1, 7), function(1, 7)]))
                .err(),
            Some(PlanError::Declaration(DeclarationError::DuplicateAnchor(
                Anchor::new(7)
            )))
        );
    }

    #[test]
    fn declaration_with_undefined_extension_urn() {
        let registry = Registry::new([]).unwrap();
        assert_eq!(
            registry.parse_plan(plan(vec![function(2, 7)])).err(),
            Some(PlanError::Declaration(
                DeclarationError::UndefinedSimpleExtension(Anchor::new(2))
            ))
        );
    }
}
