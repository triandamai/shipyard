//! Built-in event sources for PostgreSQL platform events and Docker daemon streams.

pub mod docker_events;
pub mod platform_events;

pub use docker_events::DockerEventsSource;
pub use platform_events::PlatformEventsSource;
