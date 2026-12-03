// SPDX-License-Identifier: Apache-2.0

//! Parsing of [proto](crate::proto) types.

mod version;
use std::collections::{HashMap, hash_map::Entry};

pub use version::{Version, VersionError};

mod plan_version;
pub use plan_version::{PlanVersion, PlanVersionError};

use crate::{
    parse::{Anchor, context::ContextError, proto::extensions::SimpleExtensionUrn},
    urn::Urn,
};

pub mod extensions;

/// The simple extensions of a Substrait plan.
///
/// At the moment, this only tracks simple extension URNs by anchor.
#[derive(Default)]
pub struct PlanExtensions {
    simple_extensions: HashMap<Anchor<SimpleExtensionUrn>, Urn>,
}

impl super::Context for PlanExtensions {}

impl PlanExtensions {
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
}
