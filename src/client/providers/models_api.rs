//! The API that lists the models of a provider.
use crate::config::providers::ModelData;

use serde::Deserialize;
use serde_json::Value;

pub struct ModelsApi {
    /// With the query for as many models as possible at once.
    pub path: &'static str,
    /// Reads the models PenPen can use. What the API does not tell stays unset.
    pub read: fn(&Value) -> Vec<ModelData>,
}

/// The items of a list that have the shape expected. A provider may add others.
pub fn read_items<T: for<'de> Deserialize<'de>>(list: &Value) -> Vec<T> {
    let items = list.as_array().into_iter().flatten();
    items.filter_map(|v| T::deserialize(v).ok()).collect()
}
