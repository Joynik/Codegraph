//! Persisted language and bridge records. No dependency on a parser or resolver.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};
pub mod build;
pub mod cargo;
pub mod dart;
pub mod dom;
pub mod ffi;
pub mod swift;

/// Typed, compile-time slots. Disabled providers allocate no space per module.
/// Slot identifiers are also stable persisted field names.
macro_rules! slots {
 ($( $feature:literal => $name:ident : $ty:ty, $empty:literal );+ $(;)?)=>{
 #[derive(Default,Serialize,Deserialize,Clone)]
 pub struct LanguageData {
 $(#[cfg(feature=$feature)]
 #[serde(default,skip_serializing_if=$empty)]
 pub $name:$ty,)+
 }
 }
}
slots! {
 "dom" => dom:Option<Box<crate::dom::Data>>, "Option::is_none";
 "dart" => dart_imports:Vec<crate::dart::Import>, "Vec::is_empty";
 "dart" => dart_scope:Option<Box<crate::dart::Scope>>, "Option::is_none";
 "swift" => swift:Option<Box<crate::swift::Data>>, "Option::is_none";
}
pub mod config;
