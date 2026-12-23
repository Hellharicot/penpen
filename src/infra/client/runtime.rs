//! Adapter implementing `domain::client::ClientRuntime` on top of `infra::client`.
use super::known_models::{check_clients, list_models, retrieve_model};
use super::pipeline::init_client;
use super::transport::debug::is_debug;
use crate::domain::client::{Client, ClientRuntime, Model};
use crate::domain::config::settings::{ProviderSettings, Shared};

use anyhow::Result;

/// Default `ClientRuntime` backed by the configured HTTP providers in `infra::client`.
#[derive(Debug, Default)]
pub struct InfraClientRuntime;

impl ClientRuntime for InfraClientRuntime {
    fn list_models(&self, config: &ProviderSettings) -> Vec<Model> {
        list_models(config)
    }

    fn retrieve_model(&self, config: &ProviderSettings, id: &str) -> Result<Model> {
        retrieve_model(config, id)
    }

    fn check_clients(&self, config: &ProviderSettings) -> Result<()> {
        check_clients(config)
    }

    fn init_client(
        &self,
        settings: &Shared<ProviderSettings>,
        model: Model,
    ) -> Result<Box<dyn Client>> {
        init_client(settings, model)
    }

    fn is_debug(&self) -> bool {
        is_debug()
    }
}
