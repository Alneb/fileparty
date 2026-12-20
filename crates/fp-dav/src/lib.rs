//! WebDAV protocol pieces (RFC 4918), free of HTTP-framework types: request bodies
//! ([`xml`]), response bodies ([`ms`]), and the lock table ([`lock`]). The handlers, which do
//! every file operation through the VFS and up2k like the rest of the server, are in
//! `fp-http/src/dav.rs`.

pub mod lock;
pub mod ms;
pub mod xml;

pub use lock::{
    Depth, Holder, Lock, LockError, LockKey, LockKind, LockTable, WOPI_LOCK_MAX, WOPI_LOCK_TTL,
    WopiConflict,
};
pub use ms::{Multistatus, Resource};
pub use xml::{LockInfo, PropFind, PropName, Scope, XmlError};
