// SPDX-License-Identifier: Apache-2.0

//! Parsing of [crate::proto::extensions] types.

mod simple_extension_declaration;
pub use simple_extension_declaration::{
    ExtensionFunction, ExtensionType, ExtensionTypeVariation, SimpleExtensionDeclaration,
    SimpleExtensionDeclarationError,
};

mod simple_extension_urn;
pub use simple_extension_urn::{SimpleExtensionUrn, SimpleExtensionUrnError};
