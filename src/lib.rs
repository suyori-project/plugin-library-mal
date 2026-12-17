//! Official Suyori MyAnimeList v2 library synchronization plugin.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod config;
pub mod mal;
pub mod service;

use std::sync::Arc;

use suyori_contracts::connectrpc::Router;
use suyori_contracts::suyori::plugin::v1::LibraryPluginServiceExt;
use suyori_plugin_sdk::PluginServer;

pub use config::{MalConfig, MalConfigError};
pub use service::{MalLibraryPlugin, PLUGIN_ID, PLUGIN_LICENSE_SPDX, PLUGIN_NAME};

/// Assemble a ConnectRPC [`Router`] exposing `PluginService` and `LibraryPluginService`.
///
/// Suitable for mounting in-process inside `plugin-runner` or testing in memory.
pub fn build_router(config: MalConfig) -> Router {
    let plugin = MalLibraryPlugin::new(config);
    PluginServer::with_lifecycle(plugin.clone())
        .register(|router| Arc::new(plugin).register(router))
        .into_router()
}
