// SPDX-License-Identifier: Apache-2.0

//! Parsing of [proto::Plan].

use thiserror::Error;

use crate::{
    parse::{
        Context as _,
        proto::{
            PlanExtensions, Version, VersionError,
            extensions::{SimpleExtensionDeclarationError, SimpleExtensionUrnError},
        },
        text::simple_extensions::Registry,
    },
    proto,
};

/// A parsed [proto::Plan], linked to the [Registry] that defines its extensions.
///
/// The version and simple extensions are parsed. Relations are kept as
/// protobuf for now, and other plan fields are not retained yet.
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
    /// function and type references.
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
    SimpleExtensionDeclaration(#[from] SimpleExtensionDeclarationError),
}

impl Registry {
    /// Parse a plan whose extensions are defined in this registry.
    ///
    /// Function and type references are resolved when looked up through
    /// [Plan::extensions], not while parsing.
    pub fn parse_plan(&self, plan: proto::Plan) -> Result<Plan<'_>, PlanError> {
        let proto::Plan {
            version,
            extension_urns,
            extensions,
            relations,
            ..
        } = plan;

        let version = Version::try_from(version.ok_or(VersionError::Missing)?)?;

        let mut plan_extensions = PlanExtensions::new(self);
        for extension_urn in extension_urns {
            plan_extensions.parse(extension_urn)?;
        }
        for declaration in extensions {
            plan_extensions.parse(declaration)?;
        }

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
        parse::context::ContextError,
        proto::extensions::simple_extension_declaration as declaration, version,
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
        let add = plan.extensions().scalar_function(7).unwrap();
        assert_eq!(add.signature(), "add:i32_i32");
    }

    #[test]
    fn missing_version() {
        let registry = Registry::new([]).unwrap();
        let plan = proto::Plan {
            version: None,
            ..plan(vec![])
        };
        assert!(matches!(
            registry.parse_plan(plan),
            Err(PlanError::Version(VersionError::Missing))
        ));
    }

    #[test]
    fn invalid_extension_urn() {
        let registry = Registry::new([]).unwrap();
        let mut plan = plan(vec![]);
        plan.extension_urns[0].urn = "not a urn".to_string();
        assert!(matches!(
            registry.parse_plan(plan),
            Err(PlanError::SimpleExtensionUrn(
                SimpleExtensionUrnError::InvalidUrn(_)
            ))
        ));
    }

    #[test]
    fn declaration_with_undefined_extension_urn() {
        let registry = Registry::new([]).unwrap();
        assert!(matches!(
            registry.parse_plan(plan(vec![function(2, 7)])),
            Err(PlanError::SimpleExtensionDeclaration(
                SimpleExtensionDeclarationError::Context(ContextError::UndefinedSimpleExtension(_))
            ))
        ));
    }
}
