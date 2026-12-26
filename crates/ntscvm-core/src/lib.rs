//! Core virtualization, QMP port forwarding, image downloader, diagnostics,
//! and guest agent client for NtscVM-Cage.

pub mod agent_channel;
pub mod agent_client;
pub mod arch;
pub mod config;
pub mod diagnose;
pub mod doctor;
pub mod downloader;
pub mod events;
pub mod host_metrics;
pub mod job_object;
pub mod lan_hub;
pub mod lock;
pub mod manager;
pub mod paths;
pub mod provisioner;
pub mod qemu;
pub mod qmp;
pub mod secrets;
pub mod updater;

pub use agent_client::AgentClient;
pub use arch::*;
pub use diagnose::{
    CacheCleanResult, FailureDiagnosis, HostProxyDetection, ProvisionLogChunk, RemediationAction,
    RemediationActionKind,
};
pub use host_metrics::HostMetricsSampler;
pub use job_object::JobObject;
pub use lock::InstanceLock;
pub use manager::VmManager;
pub use paths::AppPaths;
pub use qmp::QmpClient;
