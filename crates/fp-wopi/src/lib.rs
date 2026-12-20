//! WOPI host pieces for Euro-Office (and other WOPI editors), free of HTTP-framework types:
//! discovery ([`discovery`]), sessions ([`sessions`]), CheckFileInfo and the launch page
//! ([`info`]), PUT_RELATIVE names ([`names`]). Locks live in the WebDAV lock table
//! (`fp_dav::LockTable`, shared on purpose); the handlers are in `fp-http/src/wopi.rs`.
//! Design: docs/WOPI.md.

pub mod discovery;
pub mod info;
pub mod names;
pub mod sessions;

pub use discovery::{Discovery, DiscoveryError, Fetcher, Mode, frame_url};
pub use info::{
    CheckFileInfo, GATE_COOKIE, GATE_ENTER, Launch, enter_page, iso_time, launch_page,
    same_origin_path,
};
pub use names::{BadName, numbered, relative_target};
pub use sessions::{Session, SessionDb, SessionError, WOPI_DB_NAME};
