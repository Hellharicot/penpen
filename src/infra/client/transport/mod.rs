//! Moving bytes: sending a request, cutting a streamed reply into events, reading
//! an error. Providers never use it.

pub mod debug;
pub mod extensions;
pub mod framing;
pub mod rate_limited;
pub mod request;
pub mod response;
