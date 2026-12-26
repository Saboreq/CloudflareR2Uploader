//! Loads the network stack the finished app needs, so that memory is compared fairly.

use std::sync::OnceLock;

use aws_sdk_s3::{
    Client, Config,
    config::{
        BehaviorVersion, Credentials, Region, RequestChecksumCalculation, retry::RetryConfig,
    },
};
use tokio::runtime::{Builder, Runtime};

/// Kept for the life of the process, as the finished app would.
static NETWORK: OnceLock<(Runtime, Client)> = OnceLock::new();

/// Starts the runtime and sends one request that cannot succeed. Port 1 on this PC has no server,
/// and the credentials are made up, so R2 is never contacted.
pub fn warm_up() {
    let (runtime, client) = NETWORK.get_or_init(|| {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("the Tokio runtime must start");
        (runtime, client())
    });
    runtime.spawn(async move {
        // The failure is expected. The attempt is what loads the network code.
        let _ = client.list_objects_v2().bucket("proof").send().await;
    });
}

fn client() -> Client {
    let config = Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new("auto"))
        .endpoint_url("https://127.0.0.1:1")
        .credentials_provider(Credentials::new("made-up", "made-up", None, None, "proof"))
        .force_path_style(true)
        .retry_config(RetryConfig::disabled())
        .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
        .build();
    Client::from_conf(config)
}
