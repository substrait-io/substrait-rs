// SPDX-License-Identifier: Apache-2.0

//! Parsing of [proto](crate::proto) types.

mod version;
use std::collections::{HashMap, hash_map::Entry};

pub use version::{Version, VersionError};

mod plan_version;
pub use plan_version::{PlanVersion, PlanVersionError};

use crate::{
    parse::{
        Anchor,
        context::ContextError,
        proto::extensions::{
            ExtensionFunction, ExtensionType, ExtensionTypeVariation, SimpleExtensionUrn,
        },
        text::simple_extensions::Registry,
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
    pub fn new(registry: &'r Registry) -> Self {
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
