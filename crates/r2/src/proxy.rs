//! The HTTP client of a connection. It goes through whatever proxy applies when a request is sent.

use std::{
    fmt,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use aws_smithy_http_client::{
    Connector,
    proxy::ProxyConfig,
    tls::{Provider, rustls_provider::CryptoMode},
};
use aws_smithy_runtime_api::client::{
    http::{
        HttpConnector, HttpConnectorFuture, HttpConnectorSettings, SharedHttpClient,
        SharedHttpConnector, http_client_fn,
    },
    orchestrator::HttpRequest,
    result::ConnectorError,
};
use url::Url;

/// Returns the address of the proxy for an address, or nothing for a direct connection. It may take a
/// while. The address may contain a password, so it must not get into the log.
type FindProxy = dyn Fn(&Url) -> Option<String> + Send + Sync;

pub(crate) fn http_client(
    find: impl Fn(&Url) -> Option<String> + Send + Sync + 'static,
) -> SharedHttpClient {
    let find: Arc<FindProxy> = Arc::new(find);
    // The SDK asks for each request, always with the same settings.
    let connector = OnceLock::new();
    http_client_fn(move |settings, _| {
        connector
            .get_or_init(|| {
                SharedHttpConnector::new(Proxied {
                    find: find.clone(),
                    settings: settings.clone(),
                    current: Arc::default(),
                })
            })
            .clone()
    })
}

/// Keeps open connections for as long as the proxy stays the same.
#[derive(Clone)]
struct Proxied {
    find: Arc<FindProxy>,
    settings: HttpConnectorSettings,
    current: Arc<Mutex<Option<Current>>>,
}

struct Current {
    proxy: Option<String>,
    connector: SharedHttpConnector,
}

impl fmt::Debug for Proxied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Proxied")
    }
}

impl Proxied {
    fn connector(&self, proxy: Option<String>) -> Result<SharedHttpConnector, ConnectorError> {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(current) = &*current
            && current.proxy == proxy
        {
            return Ok(current.connector.clone());
        }
        let config = match &proxy {
            // Only for HTTPS. Without encryption there are only test servers on this PC.
            Some(address) => ProxyConfig::https(address.as_str())
                .map_err(|error| ConnectorError::user(error.into()))?,
            None => ProxyConfig::disabled(),
        };
        let connector = Connector::builder()
            .connector_settings(self.settings.clone())
            .proxy_config(config)
            .tls_provider(Provider::Rustls(CryptoMode::AwsLc))
            .build();
        let connector = SharedHttpConnector::new(connector);
        *current = Some(Current {
            proxy,
            connector: connector.clone(),
        });
        Ok(connector)
    }
}

impl HttpConnector for Proxied {
    fn call(&self, request: HttpRequest) -> HttpConnectorFuture {
        let this = self.clone();
        HttpConnectorFuture::new(async move {
            let url =
                Url::parse(request.uri()).map_err(|error| ConnectorError::user(error.into()))?;
            // The first connector also reads the certificates of this PC, which takes a moment.
            let connector = tokio::task::spawn_blocking(move || this.connector((this.find)(&url)))
                .await
                .map_err(|error| ConnectorError::other(error.into(), None))??;
            connector.call(request).await
        })
    }
}
