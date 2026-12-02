// SPDX-License-Identifier: Apache-2.0

//! A parse context.

use thiserror::Error;

use crate::parse::proto::extensions::{
    ExtensionFunction, ExtensionType, ExtensionTypeVariation, SimpleExtensionUrn,
};
use crate::parse::{Anchor, Parse};

/// A parse context.
///
/// Parsing Substrait data is context-sensitive. This trait provides methods
/// that can be used by parser implementations to parse Substrait data.
pub(crate) trait Context {
    /// Parse an item with this context.
    ///
    /// See [Parse::parse].
    fn parse<T: Parse<Self>>(&mut self, item: T) -> Result<T::Parsed, T::Error>
    where
        Self: Sized,
    {
        item.parse(self)
    }
}

/// Parse context errors.
#[derive(Debug, Error, PartialEq)]
pub enum ContextError {
    /// Undefined reference to simple extension.
    #[error("undefined reference to simple extension with anchor `{0}`")]
    UndefinedSimpleExtension(Anchor<SimpleExtensionUrn>),

    /// Duplicate anchor for simple extension.
    #[error("duplicate anchor `{0}` for simple extension")]
    DuplicateSimpleExtension(Anchor<SimpleExtensionUrn>),

    /// Duplicate anchor for extension type.
    #[error("duplicate anchor `{0}` for extension type")]
    DuplicateExtensionType(Anchor<ExtensionType>),

    /// Duplicate anchor for extension type variation.
    #[error("duplicate anchor `{0}` for extension type variation")]
    DuplicateExtensionTypeVariation(Anchor<ExtensionTypeVariation>),

    /// Duplicate anchor for extension function.
    #[error("duplicate anchor `{0}` for extension function")]
    DuplicateExtensionFunction(Anchor<ExtensionFunction>),

    /// Unsupported simple extension urn.
    #[error("unsupported simple extension urn: {0}")]
    UnsupportedUrn(String),
}
