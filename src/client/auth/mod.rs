//! How requests are authorized, when an API key is not enough.

mod aws;
mod google;

pub use self::aws::{AwsCredentials, sign_post};
pub use self::google::google_access_token;

#[cfg(test)]
pub use self::google::cache_token;
